//! Build the pipeline under its own recorder, without locking rom2rust.exe.
use rom2rust::{flame, leash::{Out, Program}};
use std::path::Path;

fn main() {
    let rust = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = rust.parent().unwrap();
    let options: Vec<_> = std::env::args_os().skip(1).collect();
    if !options.is_empty() && !(options.len() == 1 && options[0] == "--release") {
        eprintln!("Usage: pipeline_build [--release]");
        std::process::exit(2);
    }
    println!("Build map: {}#build", root.join("PIPELINE.html").display());
    let result = flame::command("pipeline-build", &[rust.into()], &flame::output(root), || {
        Program::new("cargo").args(["build", "--locked"]).args(options).folder(rust).out(Out::Shown).run()
    });
    match result {
        Ok(done) => std::process::exit(done.code as i32),
        Err(e) => { eprintln!("Cargo could not run: {e}"); std::process::exit(1); }
    }
}
