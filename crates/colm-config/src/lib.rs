//! OpenBench-style unified YAML configuration (`api_version: colm/v1`) for CoLM-Desktop.

pub mod export;
pub mod merge;
pub mod render;
pub mod schema;
pub mod template;
pub mod validate;

pub use export::export_case;
pub use merge::{
    apply_overrides, deep_merge, load_config, load_yaml_value_with_extends, parse_config_str,
    LoadedConfig,
};
pub use render::{
    case_directories, render_case_nml, render_cdr_toml, render_forcing_nml, render_hybrid_toml,
    render_project, RenderResult, RenderedCase,
};
pub use schema::*;
pub use template::init_template;
pub use validate::{validate_config, ValidationReport, ValidationSummary};

impl ColmConfig {
    pub fn to_yaml(&self) -> anyhow::Result<String> {
        Ok(serde_yaml_ng::to_string(self)?)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod render_regressions;
