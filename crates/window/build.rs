//! On Windows the program file carries the logo and its name: Explorer, the taskbar and the Task Manager read them from there.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/logo.ico");
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/logo.ico").set("ProductName", "Loafinity").set("FileDescription", "Loafinity");
        r.compile().expect("the logo goes in the program file");
    }
}
