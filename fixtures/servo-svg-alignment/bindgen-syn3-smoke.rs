fn main() {
    let bindings = bindgen::builder()
        .header_contents(
            "servo_ffi_ast.h",
            r#"
typedef struct ServoFfiAst {
    unsigned int tag;
    unsigned int ready : 1;
} ServoFfiAst;

int servo_ffi_read(const ServoFfiAst *value);
void servo_ffi_reset(ServoFfiAst *value);
"#,
        )
        .allowlist_item("ServoFfiAst|servo_ffi_read|servo_ffi_reset")
        .sort_semantically(true)
        .merge_extern_blocks(true)
        .formatter(bindgen::Formatter::Prettyplease)
        .generate()
        .expect("generate and pretty-print Clang declarations")
        .to_string();
    let parsed = syn::parse_file(&bindings).expect("parse the formatted bindings");
    let mut blocks = parsed.items.iter().filter_map(|item| match item {
        syn::Item::ForeignMod(block) => Some(block),
        _ => None,
    });
    let block = blocks
        .next()
        .expect("the two functions have an extern block");
    assert!(blocks.next().is_none(), "the extern blocks were merged");
    assert_eq!(block.items.len(), 2);
    for (item, name) in block
        .items
        .iter()
        .zip(["servo_ffi_read", "servo_ffi_reset"])
    {
        let syn::ForeignItem::Fn(function) = item else {
            panic!("expected the foreign function {name}");
        };
        assert_eq!(function.sig.ident, name);
    }
    assert!(
        parsed.items[..parsed.items.len() - 1]
            .iter()
            .any(|item| matches!(item, syn::Item::Struct(item) if item.ident == "ServoFfiAst")),
        "the formatted output contains the Clang struct declaration",
    );
    print!("{bindings}");
}
