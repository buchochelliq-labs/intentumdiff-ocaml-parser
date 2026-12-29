fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    if std::env::var("TARGET").unwrap_or_default() == "wasm32-wasip2" {
        println!("cargo:rustc-link-lib=static=tree_sitter_ocaml");
        println!("cargo:rustc-link-search=native={manifest}/lib");
        println!("cargo:rerun-if-changed=lib/libtree_sitter_ocaml.a");
        return;
    }

    let mut cfg = cc::Build::new();
    cfg.std("c11").include("grammars/ocaml/src").warnings(false);
    if std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default() == "msvc" {
        cfg.flag("-utf-8");
    }
    for grammar in ["ocaml", "interface"] {
        cfg.file(format!("grammars/{grammar}/src/parser.c"));
        cfg.file(format!("grammars/{grammar}/src/scanner.c"));
    }
    println!("cargo:rerun-if-changed=grammars");
    println!("cargo:rerun-if-changed=common");
    cfg.compile("tree_sitter_ocaml");
}
