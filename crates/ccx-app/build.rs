fn main() {
    println!("cargo:rerun-if-changed=../../assets/ccx.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/ccx.ico");
        // Task Manager labels the app group with FileDescription; without it the group shows the bare exe name.
        res.set("FileDescription", "ccx");
        res.set("ProductName", "ccx");
        res.compile().expect("embed icon");
    }
}
