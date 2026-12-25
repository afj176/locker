use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-env-changed=LOCKER_WINDOWS_RES");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && let Ok(resource) = env::var("LOCKER_WINDOWS_RES")
    {
        println!("cargo:rerun-if-changed={resource}");
        println!("cargo:rustc-link-arg={resource}");
    }
    println!("cargo:rerun-if-changed=ui");
    let mut source = String::from(
        "fn asset(path: &str) -> Option<(&'static str, &'static [u8])> { match path {\n",
    );
    for folder in ["ui", "ui/assets"] {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let mime = match path.extension().and_then(|s| s.to_str()).unwrap_or("") {
                "html" => "text/html; charset=utf-8",
                "css" => "text/css",
                "js" => "text/javascript",
                "webp" => "image/webp",
                "svg" => "image/svg+xml",
                "woff2" => "font/woff2",
                _ => continue,
            };
            let name = path
                .strip_prefix("ui")
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let absolute = path.canonicalize().unwrap();
            source.push_str(&format!(
                "  \"/{name}\" => Some(({mime:?}, include_bytes!({absolute:?}))),\n"
            ));
        }
    }
    source.push_str("_ => None } }");
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("assets.rs"),
        source,
    )
    .unwrap();
}
