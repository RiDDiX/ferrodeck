fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let rc = out.join("ferrodeck.rc");
        let res = out.join("ferrodeck.res");
        println!("cargo:rerun-if-changed=FerroDeck.ico");
        println!("cargo:rerun-if-changed=fonts/OFL.txt");
        println!("cargo:rerun-if-changed=fonts/OPUS.txt");
        std::fs::write(
            &rc,
            "1 ICON \"FerroDeck.ico\"\n2 RCDATA \"fonts/OFL.txt\"\n3 RCDATA \"fonts/OPUS.txt\"\n",
        )
        .unwrap();
        let status = std::process::Command::new("llvm-rc")
            .args(["/no-preprocess", "/FO"])
            .arg(&res)
            .arg(rc)
            .status()
            .expect("Embedding the Windows icon requires llvm-rc.");
        assert!(status.success(), "Could not embed the Windows icon.");
        println!("cargo:rustc-link-arg-bin=ferrodeck={}", res.display());
    }

    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("src/main.slint", config).unwrap();
}
