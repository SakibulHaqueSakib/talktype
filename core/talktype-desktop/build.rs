fn main() {
    #[cfg(target_os = "linux")]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
            return;
        }
        let source = "../../linux-im/ibus-engine/engine.c";
        println!("cargo:rerun-if-changed={source}");
        let ibus = pkg_config::Config::new()
            .atleast_version("1.5.29")
            .probe("ibus-1.0")
            .expect("the Linux desktop build needs libibus-1.0 development headers");
        cc::Build::new()
            .includes(ibus.include_paths)
            .file(source)
            .compile("talktype_ibus");
    }
}
