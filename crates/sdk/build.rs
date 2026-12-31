fn main() -> std::io::Result<()> {
    ::lesportal_ui_lint::build()?;
    ::lesportal_ui_lint::generated::sdk()
}
