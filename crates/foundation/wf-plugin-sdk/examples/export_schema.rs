//! Print the JSON Schema of `plugin.toml` to stdout.
//!
//! Regenerate the checked-in schema with:
//! `cargo run -p wf-plugin-sdk --features schema --example export_schema > crates/foundation/wf-plugin-sdk/schema/plugin-manifest.schema.json`

fn main() {
    let schema = schemars::schema_for!(wf_plugin_sdk::manifest::PluginManifest);
    let value = serde_json::to_value(&schema).expect("schema serializes");
    println!(
        "{}",
        serde_json::to_string_pretty(&value).expect("schema pretty prints")
    );
}
