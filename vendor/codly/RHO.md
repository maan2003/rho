# Rho's codly

[codly](https://github.com/Dherse/codly) at upstream `main`
e549796cc873745d7123341a082d631fee68b528 (2.0.0 and later fixes), MIT.
`render_typst` bundles it as `@preview/codly:2.0.0` (`flake.nix` rhoTypst).

Only the published package is kept: the files `typst.toml` does not
exclude. The upstream tests, docs, examples and their 27 MB of fonts are
left out, so this is a plain copy rather than a git subtree. To update,
copy those files from a newer upstream commit and carry the changes below.

Local changes, small so they can go upstream:

- `src/lib.typ` `__codly-annotation-show`: the note is placed beside the
  brace, centred on it, as a box. Inline after the brace, a `block` note
  started a new line below the brace and pushed the brace up a row. The
  note keeps the text's font; only the brace is set in the math font.
- `src/lib.typ` `__codly-highlight-show`: a word joiner, not a weak
  space, joins a highlight to its tag, so a wrapping line keeps the tag
  beside the text it names rather than alone on the next line; a
  zero-width space after the tag lets the code that follows wrap, where it
  ran on into the annotation column.
