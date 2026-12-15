//! Times each editor stage on a file: `cargo run --release --example profile -- file.ecs`.
use std::time::Instant;
use recs_lsp::text::{Encoding, Lines};
use recs_lsp::{diagnostics, index, tokens};

fn main() {
    let path = std::env::args().nth(1).expect("file");
    let text = std::fs::read_to_string(path).unwrap();
    let t = Instant::now();
    let source = recs::source::Source::new(recs::source::FileId(0), "", &text).unwrap();
    let (ast, _) = recs::parse_partial(&source);
    println!("parse_partial   {:?}", t.elapsed());
    let t = Instant::now();
    let _ = recs::check(&source, &ast);
    println!("check           {:?}", t.elapsed());
    let t = Instant::now();
    let ix = index::build(&text, None);
    println!("index::build    {:?} ({} refs, {} locals)", t.elapsed(), ix.refs.len(), ix.locals.len());
    let lines = Lines::new(&text, Encoding::Utf16);
    let t = Instant::now();
    let data = tokens::encode(&ix, &text, &lines, None);
    println!("tokens::encode  {:?} ({} tokens)", t.elapsed(), data.len());
    let t = Instant::now();
    let value = serde_json::to_value(lsp_types::SemanticTokens { result_id: None, data }).unwrap();
    let json = serde_json::to_string(&value).unwrap();
    println!("serialize       {:?} ({} bytes)", t.elapsed(), json.len());
    let t = Instant::now();
    let compiled = diagnostics::compile(&text);
    println!("compile         {:?}", t.elapsed());
    let t = Instant::now();
    let _ = diagnostics::convert(&"file:///x.ecs".parse().unwrap(), &text, &lines, &ix, &compiled);
    println!("convert         {:?}", t.elapsed());
}
