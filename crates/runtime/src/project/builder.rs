//! Native and imported builds share one typed stage executor. Never run steps
//! through the WSL host shell. Only the namespaced runtime executes RUN.
mod dockerfile;
mod workspace;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use locker_core::build::{self, BuildSource, CopySpec, Stage, Step};
use locker_core::{
    BuildNetwork, BuildRequest, CONTEXT_LIMIT,
    changes::Resolution,
    expand::{expand, valid_variable},
    local_path,
};
use locker_images::{
    Digest, cache_root, load_config, read_limited,
    reference::Reference,
    store::{Store, parse_manifest},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Vars = BTreeMap<String, String>;

fn location(cwd: &str, path: &str) -> Result<String> {
    ensure!(
        !path.is_empty() && !path.contains('\0'),
        "empty or invalid image path"
    );
    let absolute = if path.starts_with('/') {
        path.into()
    } else {
        format!("{cwd}/{path}")
    };
    let mut parts = vec![];
    for part in absolute.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                ensure!(parts.pop().is_some(), "path escapes image");
            }
            s => parts.push(s),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}
fn make_dir(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut dir = root.to_owned();
    for part in relative.components() {
        let std::path::Component::Normal(name) = part else {
            bail!("unsafe destination")
        };
        dir.push(name);
        if let Err(e) = fs::create_dir(&dir)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "COPY or WORKDIR traverses a symlink or file"
        );
    }
    Ok(dir)
}

// Walk prior snapshots one component at a time. Never follow a link (including
// one that looks absolute inside the image) from the builder's host namespace.
fn stage_source(root: &Path, source: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    let absolute = location("/", source)?;
    for part in Path::new(&absolute[1..]).components() {
        ensure!(
            path.symlink_metadata()?.is_dir(),
            "COPY --from traverses a file or link"
        );
        path.push(part);
    }
    ensure!(
        !path
            .symlink_metadata()
            .with_context(|| format!("COPY --from missing {source}"))?
            .is_symlink(),
        "COPY --from source is a symlink"
    );
    Ok(path)
}

fn copy_tree(source: &Path, root: &Path, target: &Path, mode: Option<u32>) -> Result<()> {
    let meta = source.symlink_metadata()?;
    if meta.is_dir() {
        make_dir(root, target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_tree(&entry.path(), root, &target.join(entry.file_name()), mode)?;
        }
    } else {
        make_dir(root, target.parent().context("invalid destination")?)?;
        let out = root.join(target);
        if let Ok(existing) = out.symlink_metadata() {
            ensure!(existing.is_file(), "unsafe COPY target");
            fs::remove_file(&out)?;
        }
        if meta.is_symlink() {
            // Preserve embedded links in copied trees (e.g. node_modules/.bin)
            // as links, without resolving their targets on the host.
            std::os::unix::fs::symlink(fs::read_link(source)?, out)?;
        } else {
            ensure!(meta.is_file(), "cannot copy special files between stages");
            fs::copy(source, &out)?;
            fs::set_permissions(
                out,
                fs::Permissions::from_mode(mode.unwrap_or(meta.permissions().mode() & 0o777)),
            )?;
        }
    }
    Ok(())
}

fn copy(
    root: &Path,
    req: &BuildRequest,
    cwd: &str,
    spec: &CopySpec,
    vars: &Vars,
    previous: Option<&Path>,
) -> Result<()> {
    let mode = spec.mode;
    let paths = &spec.sources;
    let get = |k: &str| vars.get(k).cloned();
    let dest = expand(&spec.destination, &get)?;
    let relative = location(cwd, &dest)?;
    let rel = Path::new(&relative[1..]);
    if let Some(parent) = rel.parent() {
        make_dir(root, parent)?;
    }
    let is_dir = dest.ends_with('/')
        || rel.as_os_str().is_empty()
        || root
            .join(rel)
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir());
    ensure!(
        paths.len() == 1 || is_dir,
        "multiple COPY sources require a directory"
    );
    for src in paths {
        let src = expand(src, &get)?;
        if let Some(previous) = previous {
            let source = stage_source(previous, &src)?;
            let target = if is_dir && source.symlink_metadata()?.is_file() {
                rel.join(source.file_name().context("missing filename")?)
            } else {
                rel.to_owned()
            };
            copy_tree(&source, root, &target, mode)?;
            continue;
        }
        let src = src
            .trim_end_matches('/')
            .strip_prefix("./")
            .unwrap_or(src.trim_end_matches('/'));
        ensure!(local_path(src), "COPY source must stay inside context");
        let folder = src == "." || matches!(req.entries.get(src), Some(None));
        let pattern = glob::Pattern::new(src)?;
        let mut matched = false;
        for (path, data) in &req.entries {
            ensure!(local_path(path), "unsafe context path");
            let target = if folder {
                if src == "." {
                    rel.join(path)
                } else if path == src {
                    rel.to_path_buf()
                } else if let Some(suffix) =
                    path.strip_prefix(src).and_then(|s| s.strip_prefix('/'))
                {
                    rel.join(suffix)
                } else {
                    continue;
                }
            } else if path == src
                || pattern.matches_with(
                    path,
                    glob::MatchOptions {
                        require_literal_separator: true,
                        ..Default::default()
                    },
                )
            {
                if path != src {
                    ensure!(is_dir, "wildcard COPY requires a directory");
                }
                if is_dir {
                    rel.join(Path::new(path).file_name().context("missing filename")?)
                } else {
                    rel.to_path_buf()
                }
            } else {
                continue;
            };
            matched = true;
            if let Some(encoded) = data {
                make_dir(root, target.parent().context("invalid destination")?)?;
                let file = root.join(target);
                if let Ok(meta) = file.symlink_metadata() {
                    ensure!(meta.is_file(), "unsafe COPY target");
                    fs::remove_file(&file)?;
                }
                let mut f = fs::File::create_new(file)?;
                f.write_all(&STANDARD.decode(encoded)?)?;
                f.set_permissions(fs::Permissions::from_mode(mode.unwrap_or(0o644)))?;
            } else {
                make_dir(root, &target)?;
            }
        }
        ensure!(matched, "COPY source {src} missing or ignored");
    }
    Ok(())
}

fn run_stage(stage: &Path, argv: &[String], cwd: &str, env: &Vars, online: bool) -> Result<()> {
    ensure!(!argv.is_empty(), "RUN needs a command");
    let mut child = Command::new(locker_images::sibling("locker-runtime-v1")?)
        .args(online.then_some("--online"))
        .arg("--build-stage")
        .arg(stage.file_name().unwrap())
        .arg("build")
        .args(argv)
        .stdin(Stdio::piped())
        .spawn()?;
    let sent = serde_json::to_writer(child.stdin.take().unwrap(), &(env, cwd));
    let status = child.wait()?;
    ensure!(status.success(), "isolated RUN failed ({status})");
    sent?;
    Ok(())
}

fn argument(arg: &str, req: &BuildRequest, vars: &mut Vars) -> Result<()> {
    let (name, default) = arg.split_once('=').unwrap_or((arg, ""));
    ensure!(valid_variable(name), "invalid ARG name");
    let value = if let Some(val) = req.args.get(name) {
        val.clone()
    } else if arg.contains('=') {
        expand(default, &|k| vars.get(k).cloned())?
    } else {
        vars.get(name).cloned().unwrap_or_default()
    };
    vars.insert(name.to_owned(), value);
    Ok(())
}

// Include exactly the context paths a literal or wildcard COPY can read.
// Variable-expanded paths conservatively depend on the entire context.
fn inputs<'a>(
    spec: &CopySpec,
    req: &'a BuildRequest,
) -> Result<BTreeMap<&'a str, &'a Option<String>>> {
    let mut selected = BTreeMap::new();
    for source in &spec.sources {
        let source = source.trim_end_matches('/');
        let source = source.strip_prefix("./").unwrap_or(source);
        if source == "." || source.contains('$') {
            return Ok(req.entries.iter().map(|(p, v)| (p.as_str(), v)).collect());
        }
        let pattern = glob::Pattern::new(source)?;
        for (p, v) in &req.entries {
            if p == source
                || p.strip_prefix(source)
                    .is_some_and(|suffix| suffix.starts_with('/'))
                || pattern.matches_with(
                    p,
                    glob::MatchOptions {
                        require_literal_separator: true,
                        ..Default::default()
                    },
                )
            {
                selected.insert(p.as_str(), v);
            }
        }
    }
    Ok(selected)
}

fn resolve_base(policy: &str, store: &Store, tag: &Reference, base: &str) -> Result<Digest> {
    let base = Reference::parse(base)?;
    ensure!(
        base.name() != tag.name(),
        "choose a tag different from the base image"
    );
    if policy == "always" || store.cached(&base, false)?.is_none() {
        ensure!(
            policy != "never",
            "base image {} is not cached",
            base.name()
        );
        ensure!(
            Command::new(locker_images::sibling("locker-images")?)
                .args(["pull", &base.name()])
                .stdin(Stdio::null())
                .status()?
                .success(),
            "base pull failed"
        );
    }
    let digest = store
        .cached(&base, false)?
        .context("missing base image")?
        .manifest;
    Ok(digest)
}

pub fn build(policy: &str, preview: bool, dirty: &mut bool) -> Result<Resolution> {
    let bytes = read_limited(io::stdin(), CONTEXT_LIMIT * 2)?;
    evaluate(policy, preview, dirty, &bytes, None)
}

pub(super) fn check_hit(request: &[u8], report: &mut String) -> Result<Resolution> {
    evaluate("never", true, &mut false, request, Some(report))
}

fn evaluate(
    policy: &str,
    preview: bool,
    dirty: &mut bool,
    bytes: &[u8],
    mut report: Option<&mut String>,
) -> Result<Resolution> {
    ensure!(
        matches!(policy, "always" | "never" | "missing"),
        "invalid pull policy"
    );
    let req: BuildRequest = serde_json::from_slice(bytes)?;
    ensure!(report.is_none() || !req.no_cache, "forced build");
    let tag = Reference::parse(&req.tag)?;
    let cache = cache_root()?;
    let path = cache.join("build.lock");
    let (store, _guard) = if preview {
        let guard = match fs::File::open(path) {
            Ok(file) => {
                if report.is_some() {
                    file.try_lock_shared()?;
                } else {
                    file.lock_shared()?;
                }
                Some(file)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        (Store::inspect(cache.clone()), guard)
    } else {
        let store = Store::open(cache.clone())?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        lock.lock()?;
        (store, Some(lock))
    };
    let imported;
    let (stages, globals, original, graph) = match &req.source {
        BuildSource::Native(stages) => {
            ensure!(
                req.args.is_empty(),
                "native builds do not accept Dockerfile arguments"
            );
            let graph = build::validate_native(stages, req.target.as_deref(), req.network)?;
            (stages, Vars::new(), None, graph)
        }
        BuildSource::Dockerfile(text) => {
            imported = dockerfile::parse(&req, text)?;
            let graph = build::graph(&imported.stages, req.target.as_deref())?;
            (
                &imported.stages,
                imported.globals,
                Some(imported.original),
                graph,
            )
        }
    };
    let build::Graph {
        deps,
        target,
        needed,
    } = graph;
    let mut bases = BTreeMap::new();
    let mut built = BTreeMap::<usize, (Digest, Vars)>::new();
    for (id, stage) in stages.iter().enumerate().filter(|(i, _)| needed[*i]) {
        let (digest, args) = if let Some(base) = deps[id].get(&stage.base) {
            let (digest, args) = &built[base];
            (Some(digest.clone()), args.clone())
        } else if stage.base.eq_ignore_ascii_case("scratch") {
            (None, Vars::new())
        } else {
            if !bases.contains_key(&stage.base) {
                let digest = if preview {
                    let base = Reference::parse(&stage.base)?;
                    ensure!(
                        base.name() != tag.name(),
                        "choose a tag different from the base image"
                    );
                    if policy == "always" {
                        return Ok(Resolution::BasePull);
                    }
                    let Some(row) = store.peek_image(&base)? else {
                        return Ok(if policy == "never" {
                            Resolution::MissingBase
                        } else {
                            Resolution::BasePull
                        });
                    };
                    row.manifest
                } else {
                    resolve_base(policy, &store, &tag, &stage.base)?
                };
                bases.insert(stage.base.clone(), digest);
            }
            (Some(bases[&stage.base].clone()), Vars::new())
        };
        let dependencies: BTreeMap<_, _> = deps[id].iter().map(|(k, i)| (k, &built[i].0)).collect();
        let input = StageInput {
            req: &req,
            globals: &globals,
            recipe: stage,
            original: original.as_ref().map(|values| values[id].as_slice()),
            previous: dependencies,
            cache: &cache,
            store: &store,
        };
        let plan = input.keys(&digest, &args)?;
        let key = &plan.result;
        let publish = (id == target).then_some(&tag);
        let image = if preview {
            let Some(hit) = store.peek_build(publish, key)? else {
                return Ok(Resolution::Build);
            };
            if let Some(log) = report.as_mut() {
                use std::fmt::Write;
                writeln!(log, "  cached    {}  [{}]  {hit}", req.tag, stage.name)?;
            }
            hit
        } else if let Some(hit) = store.build_hit(publish, key, req.no_cache)? {
            input.touch_steps(&plan.keys)?;
            println!("  cached    {}  [{}]  {hit}", req.tag, stage.name);
            hit
        } else {
            *dirty = true;
            let (dir, settings) = input
                .execute(digest, args, &plan.keys)
                .with_context(|| format!("building stage {}", stage.name))?;
            let image = store.publish_build(publish, key, dir.path(), settings)?;
            println!("  built     {}  [{}]  {image}", req.tag, stage.name);
            image
        };
        built.insert(id, (image, plan.scope));
    }
    Ok(Resolution::Known(built[&target].0.to_string()))
}

fn declare(value: &str, req: &BuildRequest, globals: &Vars, args: &mut Vars) -> Result<()> {
    // Global ARG values are accessible to FROM. A stage must re-declare
    // them before use. A stage derived FROM another inherits its scope.
    if let Some(default) = globals.get(value) {
        args.entry(value.to_string())
            .or_insert_with(|| default.clone());
    }
    argument(value, req, args)
}

struct StageInput<'a> {
    req: &'a BuildRequest,
    globals: &'a Vars,
    recipe: &'a Stage,
    original: Option<&'a [String]>,
    previous: BTreeMap<&'a String, &'a Digest>,
    cache: &'a Path,
    store: &'a Store,
}

struct StepKey {
    input: Digest,
    generation: Option<String>,
}
struct CachePlan {
    keys: Vec<StepKey>,
    result: Digest,
    scope: Vars,
}

impl StageInput<'_> {
    // Chaining keys invalidates the changed instruction and its suffix.
    // A dependency only enters this chain when its output is first consumed.
    fn keys(&self, digest: &Option<Digest>, args: &Vars) -> Result<CachePlan> {
        let version = if self.original.is_some() {
            "locker-builder-v4"
        } else {
            "locker-native-v1"
        };
        let mut parent = Digest::of(&serde_json::to_vec(&(version, digest, args))?);
        let mut keys = Vec::new();
        let mut scope = args.clone();
        for (i, step) in self.recipe.steps.iter().enumerate() {
            let mut files = BTreeMap::new();
            let mut previous = None;
            let mut network = None;
            match step {
                Step::Arg(value) => declare(value, self.req, self.globals, &mut scope)?,
                Step::Run { network: n, .. } => network = Some(*n == BuildNetwork::Default),
                Step::Copy(spec) => {
                    if let Some(key) = &spec.from {
                        previous = Some(self.previous[key]);
                    } else {
                        files = inputs(spec, self.req)?;
                    }
                }
                _ => {}
            }
            let op = step.label();
            let key = Digest::of(&if let Some(original) = self.original {
                serde_json::to_vec(&(&parent, op, &original[i], &scope, network, previous, files))?
            } else {
                serde_json::to_vec(&(&parent, step, &scope, previous, files))?
            });
            // A forced RUN may download different bytes with identical inputs.
            // Publish a new execution ID alongside its tree. No cached branch
            // can then bypass the refreshed prefix, including a full-stage hit.
            let generation = if matches!(step, Step::Run { .. }) {
                let marker = self.store.step_path(&key).join("generation");
                let existing = if self.req.no_cache {
                    None
                } else {
                    fs::read_to_string(marker).ok()
                };
                Some(match existing {
                    Some(id) => id,
                    None => format!(
                        "{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)?
                            .as_nanos()
                    ),
                })
            } else {
                None
            };
            parent = Digest::of(&serde_json::to_vec(&(&key, &generation))?);
            keys.push(StepKey {
                input: key,
                generation,
            });
        }
        Ok(CachePlan {
            keys,
            result: parent,
            scope,
        })
    }

    fn touch_steps(&self, keys: &[StepKey]) -> Result<()> {
        let now = std::time::SystemTime::now();
        for (step, key) in self.recipe.steps.iter().zip(keys) {
            if step.writes()
                && let Ok(marker) = fs::File::open(self.store.step_path(&key.input).join("size"))
            {
                marker.set_modified(now)?;
            }
        }
        Ok(())
    }

    fn execute(
        &self,
        digest: Option<Digest>,
        mut args: Vars,
        keys: &[StepKey],
    ) -> Result<(tempfile::TempDir, serde_json::Value)> {
        let req = self.req;
        let cache = self.cache;
        let cfg = if let Some(base) = &digest {
            load_config(cache, &parse_manifest(&base.metadata(cache)?)?)?.config
        } else {
            Default::default()
        };
        let mut env = Vars::from([(
            "PATH".into(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
        )]);
        for pair in cfg.env.unwrap_or_default() {
            let (k, v) = pair.split_once('=').context("invalid base environment")?;
            env.insert(k.into(), v.into());
        }
        let mut cwd = cfg
            .working_dir
            .filter(|s| !s.is_empty())
            .unwrap_or("/".into());
        let mut cmd = cfg.cmd;
        let mut entry = cfg.entrypoint;
        let mut custom_cmd = false;
        let mut exposed = cfg.exposed_ports.unwrap_or_default();
        let stage = tempfile::Builder::new()
            .prefix("locker-stage-")
            .tempdir_in(cache)?;
        let root = stage.path().join("rootfs");
        let mut previous = None;
        let mut skip = 0;
        if !req.no_cache {
            for (i, step) in self.recipe.steps.iter().enumerate().rev() {
                if step.writes()
                    && let Some(path) = self.store.restore_step(&keys[i].input)?
                {
                    previous = Some(path);
                    skip = i + 1;
                    break;
                }
            }
        }
        previous = previous.or_else(|| digest.map(|id| id.snapshot(cache).join("rootfs")));
        let mut overlay = None;
        if let Some(source) = &previous {
            fs::create_dir(&root)?;
            match workspace::Overlay::new(cache, source, &root) {
                Ok(view) => overlay = Some(view),
                Err(e) => {
                    eprintln!("  private copy (overlay unavailable: {e:#})");
                    fs::remove_dir(&root)?;
                    ensure!(
                        Command::new("/bin/cp")
                            .arg("-a")
                            .arg(source)
                            .arg(&root)
                            .status()?
                            .success(),
                        "copying base snapshot failed"
                    );
                }
            }
        } else {
            fs::create_dir(&root)?;
            locker_images::prepare_mounts(&root)?;
        }
        for (i, step) in self.recipe.steps.iter().enumerate() {
            let op = step.label();
            let reused = i < skip;
            let status = if reused { "reuse" } else { "execute" };
            eprintln!(
                "  {status:<8}  {}  [{} #{}] {op}",
                req.tag,
                self.recipe.name,
                i + 1
            );
            // Replaying cheap config instructions reconstructs ENV, ARG,
            // command and cwd without storing plaintext secrets in cache keys.
            if reused && matches!(step, Step::Run { .. } | Step::Copy(_)) {
                continue;
            }
            let mut vars = args.clone();
            vars.extend(env.clone());
            let get = |k: &str| vars.get(k).cloned();
            match step {
                Step::Arg(value) => declare(value, req, self.globals, &mut args)?,
                Step::Workdir(value) => {
                    cwd = location(&cwd, &expand(value, &get)?)?;
                    if !reused {
                        make_dir(&root, Path::new(&cwd[1..]))?;
                    }
                }
                Step::Env(pairs) => {
                    for (key, val) in pairs {
                        let value = if self.original.is_some() {
                            expand(val, &get)?
                        } else {
                            val.clone()
                        };
                        env.insert(key.clone(), value);
                    }
                }
                Step::Copy(spec) => {
                    let src = spec
                        .from
                        .as_ref()
                        .map(|key| self.previous[key].snapshot(cache).join("rootfs"));
                    copy(&root, req, &cwd, spec, &vars, src.as_deref())?;
                }
                Step::Run { argv, network } => run_stage(
                    stage.path(),
                    argv,
                    &cwd,
                    &vars,
                    *network == BuildNetwork::Default,
                )?,
                Step::Command(argv) => {
                    cmd = Some(argv.clone());
                    custom_cmd = true;
                }
                Step::Entrypoint(argv) => {
                    entry = Some(argv.clone());
                    if !custom_cmd {
                        cmd = None;
                    }
                }
                Step::Expose(value) => {
                    for p in expand(value, &get)?.split_whitespace() {
                        let n = p.strip_suffix("/tcp").unwrap_or(p).parse::<u16>()?;
                        ensure!(n > 0, "invalid exposed TCP port");
                        exposed.insert(format!("{n}/tcp"), serde_json::json!({}));
                    }
                }
                Step::User(_) => {}
            }
            if !reused && step.writes() {
                previous = Some(self.store.checkpoint(
                    &keys[i].input,
                    &root,
                    previous.as_deref(),
                    keys[i].generation.as_deref(),
                )?);
            }
        }
        if let Some(mut view) = overlay {
            view.detach()?;
            fs::remove_dir(&root)?;
            let sealed = previous.as_deref().context("missing sealed stage")?;
            let (shared, copied) = self.store.stage_sealed(sealed, &root)?;
            eprintln!(
                "  overlay   [{}] publication shared {shared} bytes, copied {copied} bytes",
                self.recipe.name
            );
        }
        self.touch_steps(keys)?;
        let env: Vec<_> = env.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
        let settings = serde_json::json!({"Env":env,"Cmd":cmd,"Entrypoint":entry,"WorkingDir":cwd,"User":"1000:1000","ExposedPorts":exposed});
        Ok((stage, settings))
    }
}
