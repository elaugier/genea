fn main() {
    if let Err(error) = genea_extension_lifespan::run() {
        eprintln!("genea-extension-lifespan : {error}");
        std::process::exit(1);
    }
}
