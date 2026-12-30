//! Gives the program its icon on Windows. Elsewhere this does nothing.

fn main() {
    println!("cargo::rerun-if-changed=assets/logo/verso.ico");
    let made = embed_resource::compile_for("assets/logo/verso.rc", ["verso"], embed_resource::NONE);
    if let Err(problem) = made.manifest_optional() {
        // It works without one as well.
        println!("cargo::warning=The program gets no icon: {problem}");
    }
}
