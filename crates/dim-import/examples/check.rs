//! Checks a transcript against the import contract, without writing anything.
//!
//! Any adapter can produce the JSON this reads, in any language:
//! `cargo run -p dim-import --example check -- transcript.json`

use dim_import::{facts, preview};

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: check <transcript.json>");
    let text = std::fs::read_to_string(&path).expect("the transcript is readable");
    let transcript: dim_import::ImportedSession =
        serde_json::from_str(&text).expect("the transcript matches the contract");

    match preview(&transcript) {
        Ok(plan) => {
            println!("{} records", plan.records.len());
            for refusal in &plan.refusals {
                println!("  refused record {}: {:?}", refusal.record, refusal.kind);
            }
        }
        Err(error) => {
            println!("refused: {error:?}");
            std::process::exit(1);
        }
    }

    match facts(&transcript) {
        Ok(facts) => println!("{} facts", facts.len()),
        Err(error) => {
            println!("no facts: {error:?}");
            std::process::exit(1);
        }
    }
}
