use nabs_service_runtime::metadata::{BuildMetadata, ServiceMetadata, SupportedContract};

// Keep this capture in the service crate, at process entry before initialization.
// In an owner, declare its stable catalog ID and its actual supported contracts.
pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let metadata = ServiceMetadata::capture(
        env!("CARGO_PKG_NAME"),
        BuildMetadata {
            package_version: env!("CARGO_PKG_VERSION"),
            git_sha: option_env!("NABS_BUILD_GIT_SHA"),
            built_at_unix_ms: option_env!("NABS_BUILD_UNIX_MS"),
            sdk_crates_json: option_env!("NABS_SDK_PROVENANCE_JSON"),
        },
        &[SupportedContract {
            id: "rest.fixture",
            version: "1.0.0",
        }],
    )?;
    // CLI proof. In a service, only expose full metadata to authorized operators.
    // For existing private readiness, use metadata.readiness_version() instead.
    println!("{}", serde_json::to_string(&metadata)?);
    Ok(())
}
