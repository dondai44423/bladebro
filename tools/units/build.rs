fn main() {
    // Version cards in this test-only crate must not claim to be a product build.
    println!("cargo:rustc-env=BLADE_BUILD_ID=unit-tests");
}
