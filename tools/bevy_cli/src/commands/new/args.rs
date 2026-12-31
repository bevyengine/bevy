use clap::Args;

use crate::external_cli::cargo::install::AutoInstall;

/// The arguments of `bevy new`.
#[derive(Args)]
pub struct NewArgs {
    /// Confirm all prompts automatically
    #[arg(long = "yes")]
    pub confirm_prompts: bool,

    /// The name of the project and its folder
    pub name: String,

    /// The template to start from
    ///
    /// This is a folder, the URL of a Git repository, a GitHub repository as `org/repo`, or a short name.
    /// The short name `2d` stands for `TheBevyFlock/bevy_new_2d`. Write `./2d` for a folder with that
    /// name.
    #[arg(short, long, default_value = "minimal")]
    pub template: String,

    /// The branch of the template's repository
    #[arg(long, conflicts_with_all = ["revision", "tag"])]
    pub branch: Option<String>,

    /// The tag in the template's repository
    #[arg(long, conflicts_with_all = ["revision", "branch"])]
    pub tag: Option<String>,

    /// The commit in the template's repository
    #[arg(long, conflicts_with_all = ["tag", "branch"], alias = "rev")]
    pub revision: Option<String>,

    /// Arguments for `cargo-generate`
    #[arg(last = true, value_name = "ARGS")]
    pub forward_args: Vec<String>,
}

impl NewArgs {
    /// Whether to install missing programs without asking.
    pub(crate) fn auto_install(&self) -> AutoInstall {
        if self.confirm_prompts {
            AutoInstall::Always
        } else {
            AutoInstall::AskUser
        }
    }
}
