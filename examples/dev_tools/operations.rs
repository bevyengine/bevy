//! Binds feathers buttons and menu items to operations with `RunOperation`.
//!
//! "Add 1" raises the count. "Take 5" runs the "Take" operation with an amount of 5, and is only
//! available while the count is at least 5. "Reset" is only available while the count is above
//! zero. A widget bound to an unavailable operation is disabled, and the text under the buttons
//! shows the reason the operation gives. The "Counter" menu runs the same operations.

use bevy::{
    feathers::{
        controls::{
            FeathersButton, FeathersMenu, FeathersMenuButton, FeathersMenuItem, FeathersMenuPopup,
        },
        dark_theme::create_dark_theme,
        display::{caption, label, label_dim},
        theme::{ThemeBackgroundColor, UiTheme},
        tokens, FeathersPlugins,
    },
    operations::prelude::*,
    prelude::*,
};

#[derive(Resource)]
struct Count(i64);

#[derive(Component, Default, Clone)]
struct CountText;

#[derive(Component, Default, Clone)]
struct ReasonText;

struct Add;

impl Operation for Add {
    const ID: &'static str = "counter.add";
    const LABEL: &'static str = "Add 1";
    const DESCRIPTION: &'static str = "Raises the count by one";

    fn run() -> OperationSystem {
        OperationSystem::new(|_: InRef<OperationArgs>, mut count: ResMut<Count>| {
            count.0 += 1;
            OperationOutcome::Finished
        })
    }
}

struct Take;

impl Operation for Take {
    const ID: &'static str = "counter.take";
    const LABEL: &'static str = "Take";
    const DESCRIPTION: &'static str = "Lowers the count";
    const PARAMETERS: &'static [OperationParam] =
        &[OperationParam::new::<i64>("amount", "How much to take").required()];

    fn run() -> OperationSystem {
        OperationSystem::new(
            |InRef(args): InRef<OperationArgs>, mut count: ResMut<Count>| {
                count.0 -= args.required::<i64>("amount");
                OperationOutcome::Finished
            },
        )
    }

    fn availability() -> Option<AvailabilitySystem> {
        Some(AvailabilitySystem::new(
            |InRef(args): InRef<OperationArgs>, count: Res<Count>| {
                count.0 >= *args.required::<i64>("amount")
            },
        ))
    }

    fn unavailable_reason() -> Option<ReasonSystem> {
        Some(ReasonSystem::new(|InRef(args): InRef<OperationArgs>| {
            let amount = args.required::<i64>("amount");
            Some(format!("Needs a count of at least {amount}"))
        }))
    }
}

struct Reset;

impl Operation for Reset {
    const ID: &'static str = "counter.reset";
    const LABEL: &'static str = "Reset";
    const DESCRIPTION: &'static str = "Sets the count back to zero";

    fn run() -> OperationSystem {
        OperationSystem::new(|_: InRef<OperationArgs>, mut count: ResMut<Count>| {
            count.0 = 0;
            OperationOutcome::Finished
        })
    }

    fn availability() -> Option<AvailabilitySystem> {
        Some(AvailabilitySystem::new(
            |_: InRef<OperationArgs>, count: Res<Count>| count.0 > 0,
        ))
    }

    fn unavailable_reason() -> Option<ReasonSystem> {
        Some(ReasonSystem::new(|_: InRef<OperationArgs>| {
            Some("The count is already zero".into())
        }))
    }
}

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, FeathersPlugins, OperationsPlugin))
        .insert_resource(UiTheme(create_dark_theme()))
        .insert_resource(Count(2))
        .register_operation::<Add>()
        .register_operation::<Take>()
        .register_operation::<Reset>()
        .add_systems(Startup, scene.spawn())
        .add_systems(
            Update,
            (
                update_count_text.run_if(resource_changed::<Count>),
                update_reason_text,
            ),
        )
        .run();
}

const TAKE_AMOUNT: i64 = 5;

fn take_binding() -> RunOperation {
    RunOperation::new::<Take>().with_args(OperationArgs::new().with("amount", TAKE_AMOUNT))
}

fn take_caption() -> String {
    format!("{} {TAKE_AMOUNT}", Take::LABEL)
}

fn scene() -> impl SceneList {
    let add = RunOperation::new::<Add>();
    let take = take_binding();
    let reset = RunOperation::new::<Reset>();
    bsn_list! {
        Camera2d
        --
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            row_gap: px(16),
        }
        ThemeBackgroundColor(tokens::WINDOW_BG)
        Children [
            @counter_menu()
            --
            Node {
                align_items: AlignItems::Center,
                column_gap: px(10),
            }
            Children [
                @FeathersButton { @caption: bsn! { @caption(Add::LABEL) } }
                add
                --
                @FeathersButton { @caption: bsn! { @caption(take_caption()) } }
                take
                --
                @FeathersButton { @caption: bsn! { @caption(Reset::LABEL) } }
                reset
                --
                @label("2") CountText
            ]
            --
            @label_dim("") ReasonText
        ]
    }
}

fn counter_menu() -> impl Scene {
    let add = RunOperation::new::<Add>();
    let take = take_binding();
    let reset = RunOperation::new::<Reset>();
    bsn! {
        @FeathersMenu
        Children [
            @FeathersMenuButton { @caption: bsn! { @caption("Counter") } }
            --
            @FeathersMenuPopup
            Children [
                @FeathersMenuItem { @caption: bsn! { @caption(Add::LABEL) } }
                add
                --
                @FeathersMenuItem { @caption: bsn! { @caption(take_caption()) } }
                take
                --
                @FeathersMenuItem { @caption: bsn! { @caption(Reset::LABEL) } }
                reset
            ]
        ]
    }
}

fn update_count_text(count: Res<Count>, mut text: Single<&mut Text, With<CountText>>) {
    text.0 = count.0.to_string();
}

fn update_reason_text(
    buttons: Query<(&RunOperation, &OperationUnavailableReason), With<FeathersButton>>,
    operations: Res<Operations>,
    mut text: Single<&mut Text, With<ReasonText>>,
) {
    let reasons: Vec<String> = buttons
        .iter()
        .map(|(run, reason)| {
            let label = operations.get(&run.id).map_or("", |info| info.label());
            format!("{label}: {reason}")
        })
        .collect();
    let reasons = reasons.join("\n");
    if text.0 != reasons {
        text.0 = reasons;
    }
}
