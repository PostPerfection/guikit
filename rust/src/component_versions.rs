use postkit::component_versions::ComponentVersion;

pub fn installed_components(
    application_name: &str,
    application_version: &str,
) -> Vec<ComponentVersion> {
    let mut versions =
        postkit::component_versions::installed_components(application_name, application_version);
    versions.push(ComponentVersion::new("g2g-player", g2g_player::VERSION));
    versions
}
