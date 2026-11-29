# Rho's codly

[codly](https://github.com/Dherse/codly) at upstream `main`
e549796cc873745d7123341a082d631fee68b528 (2.0.0 and later fixes), MIT.
`render_typst` bundles it as `@preview/codly:2.0.0` (`flake.nix` rhoTypst).

Only the published package is kept: the files `typst.toml` does not
exclude. The upstream tests, docs, examples and their 27 MB of fonts are
left out, so this is a plain copy rather than a git subtree. To update,
copy those files from a newer upstream commit and carry the changes below.
