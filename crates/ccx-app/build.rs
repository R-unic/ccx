fn main() {
    println!("cargo:rerun-if-changed=../../assets/ccx.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/ccx.ico");
        // Task Manager labels the app group with FileDescription; without it the group shows the bare exe name.
        res.set("FileDescription", "ccx - native front end for Claude Code");
        res.set("ProductName", "ccx");
        res.set("InternalName", "ccx");
        res.set("OriginalFilename", "ccx.exe");
        res.set("CompanyName", "R-unic");
        res.set("LegalCopyright", "Copyright (c) 2026 R-unic. MIT License.");
        res.set("Comments", "A native desktop front end for the Claude CLI. https://github.com/R-unic/ccx");
        res.compile().expect("embed icon");
    }
}
