//! Asks a language server about a symbol:
//!
//! ```text
//! cargo run -p verso-lang --example query -- <project> <symbol> [server]
//! ```

use std::error::Error;
use std::path::Path;
use std::time::{Duration, Instant};
use verso_lang::{Cancel, Client, Location, Servers, SymbolKind};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (root, name) = match args.as_slice() {
        [root, name, ..] => (std::path::absolute(root)?, name),
        _ => return Err("usage: query <project> <symbol> [server]".into()),
    };
    let servers = Servers::builtin();
    let config = match args.get(2) {
        Some(server) => servers.named(server),
        None => servers.for_root(&root).next(),
    }
    .ok_or("no language server is configured for this project")?;

    let limit = Cancel::after(Duration::from_secs(300));
    let client = timed("start", || Client::start(config, &root))?;
    println!("{}: {:?}", config.name, client.capabilities());
    timed("load", || client.wait_until_ready(&limit))?;

    let symbols = timed("symbols", || client.symbols(name, &limit))?;
    for symbol in &symbols.found {
        let place = show(&root, &symbol.location);
        println!("  {:?} {} {place}", symbol.kind, symbol.name);
    }
    let exact =
        |s: &&verso_lang::Symbol| s.name == *name || s.name.starts_with(&format!("{name}("));
    if let Some(symbol) = symbols.found.iter().find(exact) {
        let path = &symbol.location.path;
        let text = std::fs::read_to_string(path)?;
        // Some servers report the whole declaration, so look for the name.
        let start = symbol.location.bytes.start;
        let offset = start + text[start..].find(name.as_str()).unwrap_or(0);
        let document = client.open(path, text)?;
        let references = timed("references", || document.references(offset, &limit))?;
        for location in &references.found {
            println!("  {}", show(&root, location));
        }
        println!("  skipped: {:?}", references.skipped);
        if symbol.kind == SymbolKind::Function {
            let callers = timed("callers", || document.callers(offset, &limit))?;
            for caller in &callers.found {
                let place = show(&root, &caller.function.location);
                println!("  {} {place} x{}", caller.function.name, caller.calls.len());
            }
        }
    }
    timed("shutdown", || client.shutdown());
    Ok(())
}

fn timed<T>(label: &str, action: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = action();
    println!("{label}: {:.2?}", start.elapsed());
    result
}

fn show(root: &Path, location: &Location) -> String {
    let path = location.path.strip_prefix(root).unwrap_or(&location.path);
    format!("{}:{}", path.display(), location.line + 1)
}
