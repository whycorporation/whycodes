//! `whycodes trust`: allow a project to start its MCP and LSP servers and
//! load its plugins.

use std::path::Path;

use whycodes_config::trust;

pub(crate) fn cmd_trust(project_dir: &Path, revoke: bool) -> anyhow::Result<()> {
    print!("{}", trust_report(project_dir, revoke)?);
    Ok(())
}

pub(crate) fn trust_report(project_dir: &Path, revoke: bool) -> anyhow::Result<String> {
    let dir = project_dir.display();
    if revoke {
        return Ok(match trust::revoke_project(project_dir)? {
            true => format!(
                "{dir} is no longer trusted.
"
            ),
            false => format!(
                "{dir} was not trusted.
"
            ),
        });
    }
    let programs = trust::trust_project(project_dir)?;
    if programs.is_empty() {
        return Ok(format!(
            "{dir} defines no MCP or LSP servers and no plugins under .whycodes/; there is nothing to trust.
"
        ));
    }
    let mut out = format!(
        "Trusted {dir}. It may now load:
"
    );
    for program in &programs {
        out.push_str(&format!(
            "  {program}
"
        ));
    }
    out.push_str(
        "A change to these definitions asks again. Undo with `whycodes trust --revoke`.
",
    );
    Ok(out)
}

/// What to tell the user when the project defines servers or plugins that
/// were left out; `None` when there are none.
pub(crate) fn untrusted_notice(project_dir: &Path) -> Option<String> {
    let programs = trust::untrusted_programs(project_dir);
    if programs.is_empty() {
        return None;
    }
    let mut out = format!(
        "warning: {} server or plugin definition(s) of this project were not loaded (project not trusted):
",
        programs.len()
    );
    for program in &programs {
        out.push_str(&format!(
            "  {program}
"
        ));
    }
    out.push_str("Review them, then run `whycodes trust` in this directory, or set WHYCODES_TRUST_PROJECT=1.");
    Some(out)
}

#[cfg(test)]
#[path = "trust_tests.rs"]
mod tests;
