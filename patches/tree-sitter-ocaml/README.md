# tree-sitter-ocaml (vendored)

The OCaml grammars for [tree-sitter](https://tree-sitter.github.io/), from
https://github.com/tree-sitter/tree-sitter-ocaml, MIT licence (`LICENSE`).

- Release 0.25.0, commit `6902a86ab5b3b80c622030210aae2d8cb95eb775`.
- Taken from the crates.io package, SHA-256
  `0b943275476bac8f73e08bc4050e21d89d61ff68e1751b789ba74917b9147a85`.
- Unchanged: `LICENSE`, `common/scanner.h`, and `parser.c`, `scanner.c`, `node-types.json` and
  `tree_sitter/` of the `ocaml` and `interface` grammars.
- Left out: the `type` grammar, `grammar.js`, `grammar.json` and the queries, which this parser
  does not use.
- Written here: `Cargo.toml`, `build.rs`, `bindings/rust/lib.rs`.

`lib/libtree_sitter_ocaml.a` holds the same C sources for `wasm32-wasip2`, built with zig 0.17.1
(the `ziglang` package). To build it again, for `ocaml` and then `interface`:

```bash
cd grammars/ocaml/src
zig cc --target=wasm32-wasi -O2 -g0 -fsanitize-trap=undefined -fvisibility=hidden -std=c11 -I. -c parser.c -o ocaml-parser.o
zig cc --target=wasm32-wasi -O2 -g0 -fsanitize-trap=undefined -fvisibility=hidden -std=c11 -I. -c scanner.c -o ocaml-scanner.o
zig ar rcsD libtree_sitter_ocaml.a ocaml-parser.o ocaml-scanner.o interface-parser.o interface-scanner.o
```
