//! Creates a new project with `cargo-generate`.

use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

pub use args::*;

use crate::external_cli::{CommandExt, Package};

mod args;

const TEMPLATE_ORG: &str = "TheBevyFlock";
const TEMPLATE_PREFIX: &str = "bevy_new_";

/// A repository in the [answer of GitHub](https://docs.github.com/en/rest/repos/repos?apiVersion=2022-11-28#list-organization-repositories).
#[derive(Debug, Deserialize)]
struct Repository {
    /// The URL to clone it from. The field `url` of the answer is one of the API.
    html_url: String,
    name: String,
}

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
    match find_template(&args.template, fetch_template_repositories)? {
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

/// Finds the template that `template` stands for. Only a short name needs the list of `repositories`.
fn find_template(
    template: &str,
    repositories: impl FnOnce() -> anyhow::Result<Vec<Repository>>,
) -> anyhow::Result<Template> {
    if let Some(folder) = expand_folder(template)? {
        return Ok(Template::Folder(folder));
    }
    if template.contains(':') {
        return Ok(Template::Git(template.to_owned()));
    }
    if let Some(url) = expand_github_shortform(template) {
        return Ok(Template::Git(url));
    }
    let url = repositories().and_then(|repositories| expand_builtin(template, &repositories));
    let url = if Path::new(template).is_dir() {
        url.with_context(|| {
            format!(
                "use `./{template}` for the folder with this name. `{template}` is a short name"
            )
        })
    } else {
        url
    };
    url.map(Template::Git)
}

/// The folder that `template` names, unless it can only be something else.
fn expand_folder(template: &str) -> anyhow::Result<Option<PathBuf>> {
    let path = Path::new(template);
    let is_path = path.is_absolute()
        || matches!(
            path.components().next(),
            Some(Component::CurDir | Component::ParentDir)
        );
    if path.is_dir() && (is_path || path.components().count() > 1) {
        return Ok(Some(path.to_owned()));
    }
    anyhow::ensure!(!is_path, "there is no folder {template}");
    Ok(None)
}

/// Finds the repository of `TheBevyFlock` with the short name `template`.
fn expand_builtin(template: &str, repositories: &[Repository]) -> anyhow::Result<String> {
    let templates: Vec<_> = repositories
        .iter()
        .filter_map(|repository| Some((repository.name.strip_prefix(TEMPLATE_PREFIX)?, repository)))
        .collect();
    let found = templates.iter().find(|(name, _)| *name == template);
    let names = || templates.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    found
        .map(|(_, repository)| repository.html_url.clone())
        .with_context(|| {
            format!(
                "there is no template \"{template}\". The short names are: {}",
                names().join(", ")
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

/// Asks GitHub for the repositories of `TheBevyFlock`.
fn fetch_template_repositories() -> anyhow::Result<Vec<Repository>> {
    let url = format!("https://api.github.com/orgs/{TEMPLATE_ORG}/repos?per_page=100");
    let answer = ureq::get(&url)
        .header(
            "User-Agent",
            concat!("bevy_cli/", env!("CARGO_PKG_VERSION")),
        )
        .header("Accept", "application/json")
        .call()
        .and_then(|mut answer| answer.body_mut().read_json());
    answer.context(
        "GitHub did not send the list of templates, which a short name needs. The URL of a repository, \
        `org/repo` or a folder works without it",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline() -> anyhow::Result<Vec<Repository>> {
        anyhow::bail!("offline")
    }

    fn repositories() -> anyhow::Result<Vec<Repository>> {
        let names = ["bevy_cli", "bevy_new_2d", "bevy_new_minimal"];
        let repositories = names.map(|name| Repository {
            html_url: format!("https://github.com/TheBevyFlock/{name}"),
            name: name.to_owned(),
        });
        Ok(repositories.into())
    }

    fn git(url: &str) -> Template {
        Template::Git(url.to_owned())
    }

    #[test]
    fn a_short_name_is_a_repository_with_the_prefix() {
        assert_eq!(
            find_template("2d", repositories).unwrap(),
            git("https://github.com/TheBevyFlock/bevy_new_2d")
        );
    }

    #[test]
    fn an_unknown_short_name_lists_the_known_ones() {
        let error = find_template("bevy_cli", repositories).unwrap_err();
        assert!(error.to_string().ends_with("2d, minimal"), "{error}");
    }

    #[test]
    fn urls_and_repositories_need_no_list() {
        for url in [
            "https://github.com/TheBevyFlock/bevy_new_2d",
            "https://example.com/template.git",
            "git@github.com:TheBevyFlock/bevy_new_2d.git",
        ] {
            assert_eq!(find_template(url, offline).unwrap(), git(url));
        }
        assert_eq!(
            find_template("TheBevyFlock/bevy_new_2d", offline).unwrap(),
            git("https://github.com/TheBevyFlock/bevy_new_2d.git")
        );
        assert!(find_template("2d", offline).is_err());
    }

    #[test]
    fn folders_need_no_list() {
        for folder in [env!("CARGO_MANIFEST_DIR"), "./src", "..", "src/commands"] {
            assert_eq!(
                find_template(folder, offline).unwrap(),
                Template::Folder(folder.into())
            );
        }
    }

    #[test]
    fn a_folder_does_not_hide_a_short_name() {
        assert!(Path::new("src").is_dir());
        for repositories in [offline, repositories] {
            let error = find_template("src", repositories).unwrap_err();
            assert!(error.to_string().contains("`./src`"), "{error}");
        }
        let error = find_template("missing", offline).unwrap_err();
        assert_eq!(error.to_string(), "offline");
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
        let error = find_template("./missing", offline).unwrap_err();
        assert_eq!(error.to_string(), "there is no folder ./missing");
    }

    #[test]
    fn a_repository_has_an_organization_and_a_name() {
        assert!(is_repo_shortform("TheBevyFlock/bevy_new_minimal"));
        for other in ["2d", "a/b/c", "/b", "a/", "https://github.com/a/b"] {
            assert!(!is_repo_shortform(other), "{other}");
        }
    }
}
