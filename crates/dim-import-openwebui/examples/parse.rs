//! Reads an export and prints what it would import. Not part of the product.
//!
//! `cargo run -p dim-import-openwebui --example parse -- <export.json> <workspace>`

fn main() {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().expect("usage: parse <export.json> <cwd>");
    let cwd = arguments.next().expect("usage: parse <export.json> <cwd>");
    let export = std::fs::read_to_string(&path).expect("the export is readable");

    match dim_import_openwebui::parse_export(&export, &cwd) {
        Ok(transcripts) => {
            let records: usize = transcripts.iter().map(|one| one.records.len()).sum();
            println!("{} chats, {records} records", transcripts.len());
            let mut failures = 0;
            for transcript in &transcripts {
                let (refusals, facts) = match dim_import::facts(transcript) {
                    Ok(facts) => (0, facts.len()),
                    Err(error) => {
                        failures += 1;
                        println!("  {}  REFUSED {error:?}", transcript.source_id);
                        continue;
                    }
                };
                println!(
                    "  {}  {:>4} records  {facts:>4} facts  {refusals} refusals  {}",
                    transcript.source_id,
                    transcript.records.len(),
                    transcript.title.as_deref().unwrap_or("(untitled)")
                );
            }
            println!("{failures} chats refused");
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
