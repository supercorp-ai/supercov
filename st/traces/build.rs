fn main() {
    println!("cargo:rustc-env=SEEN_DEBUG={}", std::env::var("DEBUG").unwrap());
    println!("cargo:rustc-env=SEEN_OPT={}", std::env::var("OPT_LEVEL").unwrap());
}
