fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).unwrap();
    // What Explorer, the Task Manager and the firewall show for laci.exe.
    let mut about = winresource::WindowsResource::new();
    about.set_icon("ui/icons/app.ico").set("ProductName", "Laci").set("FileDescription", "Laci").set("OriginalFilename", "laci.exe");
    about.compile().unwrap();
}
