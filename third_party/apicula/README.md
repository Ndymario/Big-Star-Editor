# apicula (vendored)

Part of [apicula](https://github.com/scurest/apicula) by scurest, at commit
`075ba9a4d5aab3639298c7cb79018b70313500c8`, under the 0BSD license (`LICENSE`).

Upstream is a program, not a library, and depends on a windowing and OpenGL stack, so the parts Big Star needs are
kept here as a library of their own: `src/nitro` (NSBMD, NSBTX, NSBCA and the other containers), `src/nds` (geometry
commands and texture decoding), `src/primitives` (a model as vertex and index buffers), `src/util` and `src/errors.rs`.

Changes from upstream:

- `src/lib.rs` and `Cargo.toml` are new; `lib.rs` re-exports cgmath, whose matrices a pose is given in.
- `util/out_dir.rs` and `util/namers.rs` (writing files) are left out.
- The glium `implement_vertex!` line in `primitives/mod.rs` is removed.
- cgmath 0.18 instead of 0.16, without its `rand` feature, so the crate builds for the web; `primitives/mod.rs`
  imports its `One` for that.

To update: copy the same folders from a newer upstream commit, reapply the changes above, and change the commit here
and in `docs/licenses.md`.
