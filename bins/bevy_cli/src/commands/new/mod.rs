//! Creates a new project with `cargo-generate`.

use std::path::{Component, Path, PathBuf};

pub use args::*;

use crate::external_cli::{CommandExt, Package};

mod args;

/// Where a template is.
#[derive(Debug, PartialEq)]
enum Template {
    Folder(PathBuf),
    Git(String),
}

/// Creates a project from a template.
pub fn new(args: &NewArgs) -> anyhow::Result<()> {
    const PROGRAM: &str = "cargo-generate";
    check_name(&args.name)?;

    let mut cmd = CommandExt::new(PROGRAM);
    cmd.arg("generate");
    let version = [
        ("--branch", &args.branch),
        ("--tag", &args.tag),
        ("--rev", &args.revision),
    ];
    let version = version
        .into_iter()
        .find_map(|(flag, value)| Some([flag, value.as_deref()?]));
    match find_template(&args.template)? {
        Template::Folder(folder) => {
            anyhow::ensure!(
                version.is_none(),
                "a branch, tag or revision needs a template in a Git repository, and {} is a folder",
                folder.display()
            );
            cmd.arg("--path").arg(folder);
        }
        Template::Git(url) => {
            cmd.args(["--git", &url])
                .args(version.into_iter().flatten());
        }
    }
    cmd.args(&args.forward_args)
        .args(["--name", &args.name])
        .require_package(Package {
            name: PROGRAM.into(),
        })
        .ensure_status(args.auto_install())?;
    Ok(())
}

fn check_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        name.starts_with(char::is_alphabetic),
        "the name of a project starts with a letter, which \"{name}\" does not"
    );
    Ok(())
}

/// Finds the template that `template` stands for.
fn find_template(template: &str) -> anyhow::Result<Template> {
    let path = Path::new(template);
    if path.is_dir() {
        return Ok(Template::Folder(path.to_owned()));
    }
    let is_path = path.is_absolute()
        || matches!(
            path.components().next(),
            Some(Component::CurDir | Component::ParentDir)
        );
    anyhow::ensure!(!is_path, "there is no folder {template}");
    if template.contains(':') {
        return Ok(Template::Git(template.to_owned()));
    }
    expand_github_shortform(template)
        .map(Template::Git)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "there is no template \"{template}\". A template is a folder, the URL of a Git \
                repository, or a GitHub repository as `org/repo`"
            )
        })
}

/// Expands `org/repo` to the URL of that GitHub repository.
fn expand_github_shortform(template: &str) -> Option<String> {
    is_repo_shortform(template).then(|| format!("https://github.com/{template}.git"))
}

/// Whether `template` has the form `org/repo`, with the characters GitHub allows.
fn is_repo_shortform(template: &str) -> bool {
    fn is_valid_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'
    }

    let Some((org, repo)) = template.split_once('/') else {
        return false;
    };

    !org.is_empty()
        && org.chars().all(is_valid_char)
        && !repo.is_empty()
        && repo.chars().all(is_valid_char)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(url: &str) -> Template {
        Template::Git(url.to_owned())
    }

    #[test]
    fn urls_and_repositories_are_git_templates() {
        for url in [
            "https://github.com/bevyengine/template",
            "https://example.com/template.git",
            "git@github.com:bevyengine/template.git",
        ] {
            assert_eq!(find_template(url).unwrap(), git(url));
        }
        assert_eq!(
            find_template("bevyengine/template").unwrap(),
            git("https://github.com/bevyengine/template.git")
        );
    }

    #[test]
    fn folders_are_templates() {
        for folder in [
            env!("CARGO_MANIFEST_DIR"),
            "./src",
            "..",
            "src",
            "src/commands",
        ] {
            assert_eq!(
                find_template(folder).unwrap(),
                Template::Folder(folder.into())
            );
        }
    }

    #[test]
    fn another_name_is_no_template() {
        let error = find_template("missing").unwrap_err();
        assert!(error.to_string().contains("`org/repo`"), "{error}");
    }

    #[test]
    fn the_name_of_a_project_starts_with_a_letter() {
        for name in ["game", "my-game", "my_game2"] {
            assert!(check_name(name).is_ok());
        }
        for name in ["", "2d", "-game", "_game", "../game"] {
            let error = check_name(name).unwrap_err();
            assert!(
                error.to_string().contains("starts with a letter"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_missing_folder_is_named() {
        let error = find_template("./missing").unwrap_err();
        assert_eq!(error.to_string(), "there is no folder ./missing");
    }

    #[test]
    fn a_repository_has_an_organization_and_a_name() {
        assert!(is_repo_shortform("bevyengine/template"));
        for other in ["2d", "a/b/c", "/b", "a/", "https://github.com/a/b"] {
            assert!(!is_repo_shortform(other), "{other}");
        }
    }
}
