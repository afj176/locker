# locker.wiki

This is the source for Locker’s static GitHub Pages site. Node 20 or newer builds the HTML using only built-in modules. All fonts, artwork, icons and search data are served locally. Font licenses and the Phosphor and Octicons notices live beside the assets.

From the repository root, run the following commands.

```sh
node website/build.mjs
node --test website/test.mjs
python -m http.server 4173 --bind 127.0.0.1 --directory website/dist
```

Open [the local homepage](http://127.0.0.1:4173/). Rebuild after editing. The hosted `src/install.sh` and `src/install.ps1` scripts install the command from the signed Desktop packages of one release, which they name with its SHA-256 digests. The release pipeline writes that version and those digests, and `desktopVersion` in `src/ui.mjs`, when it publishes. Until the first such release they name no release.

## Publishing

GitHub Pages serves [locker.wiki](https://locker.wiki/) from the root of the `gh-pages` branch. Publish only the contents of `website/dist`, including the generated `CNAME` and `.nojekyll` files. Use a separate worktree for that branch and review the diff before pushing. All internal paths work at the repository URL and at the domain root.

The handbook in `src/handbook.mjs` uses one entry per page. The build generates navigation, search, links and a static HTML file for each entry. Keep the signed release and experimental features clearly distinguished. Run the actual quickstart with both file formats when changing examples.
