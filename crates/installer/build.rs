fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    println!("cargo:rerun-if-env-changed=CK_VERSION");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico").set("ProductName", "ContinuumKey");
        res.set("FileDescription", "ContinuumKey Setup");
        if let Ok(version) = std::env::var("CK_VERSION") {
            let part = |n| version.split('.').nth(n).and_then(|p| p.parse::<u64>().ok()).expect("CK_VERSION is x.y.z");
            let number = part(0) << 48 | part(1) << 32 | part(2) << 16;
            res.set("FileVersion", &version).set("ProductVersion", &version);
            res.set_version_info(winresource::VersionInfo::FILEVERSION, number);
            res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, number);
        }
        res.compile().expect("Windows resources");
    }
}
