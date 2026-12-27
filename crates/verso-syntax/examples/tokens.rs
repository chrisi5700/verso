//! Prints the tokens of files, and how long each file took.

use std::path::Path;
use std::time::Instant;
use verso_syntax::Language;

fn main() {
    for path in std::env::args().skip(1) {
        let text = std::fs::read_to_string(&path).expect("the file can be read");
        let Some(language) = Language::for_path(Path::new(&path)) else {
            println!("{path}: plain");
            continue;
        };
        let start = Instant::now();
        let first = language.parse(&text);
        let once = start.elapsed();
        let start = Instant::now();
        language.parse(&text);
        println!(
            "{path}: {language:?}, {} bytes, {} tokens, {once:.1?}, then {:.1?}",
            text.len(),
            first.tokens.len(),
            start.elapsed()
        );
        if text.len() < 4000 {
            for (range, token) in first.tokens {
                println!("  {token:?} {:?}", &text[range]);
            }
        }
    }
}
