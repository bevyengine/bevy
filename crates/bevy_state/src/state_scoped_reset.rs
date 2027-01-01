use core::any::TypeId;

use bevy_app::{App, SubApp};
use bevy_ecs::{
    component::{Component, Mutable},
    entity_disabling::Disabled,
    message::MessageReader,
    query::Allow,
    schedule::{common_conditions::on_message, IntoScheduleConfigs, ScheduleConfigs, SystemSet},
    system::{Query, ScheduleSystem},
};

use crate::state::{
    runnable_transition, ResetSystems, StateTransition, StateTransitionEvent, States,
};

/// The reset systems of one component and state type. Used entirely for `ambiguous_with`.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
struct ResetOf(TypeId);

/// Whether this frame's transition of `S` exits or enters `state`.
fn matches_transition<S: States>(
    transitions: &mut MessageReader<StateTransitionEvent<S>>,
    state: &S,
    phase: ResetSystems,
) -> bool {
    let matched = runnable_transition(transitions).and_then(|transition| match phase {
        ResetSystems::Exit => transition.exited.as_ref(),
        ResetSystems::Enter => transition.entered.as_ref(),
    });
    matched == Some(state)
}

fn add_reset_system<C: Component, S: States>(
    app: &mut SubApp,
    phase: ResetSystems,
    system: ScheduleConfigs<ScheduleSystem>,
) {
    app.add_systems(
        StateTransition,
        system
            .in_set(phase)
            // Skips dispatching the system on frames without a transition.
            .run_if(on_message::<StateTransitionEvent<S>>)
            .in_set(ResetOf(TypeId::of::<(C, S)>()))
            .ambiguous_with(ResetOf(TypeId::of::<(C, S)>())),
    );
}

fn add_reset_with<C: Component<Mutability = Mutable>, S: States>(
    app: &mut SubApp,
    state: S,
    phase: ResetSystems,
    reset: impl Fn(&mut C) + Send + Sync + 'static,
) {
    let system = move |mut transitions: MessageReader<StateTransitionEvent<S>>,
                       mut values: Query<&mut C, Allow<Disabled>>| {
        if matches_transition(&mut transitions, &state, phase) {
            values.iter_mut().for_each(|mut value| reset(&mut value));
        }
    };
    add_reset_system::<C, S>(app, phase, system.into_configs());
}

/// Extension trait for [`App`] adding methods for resetting resources and components on state transitions.
///
/// Resets run in [`StateTransitionSystems::Reset`](crate::state::StateTransitionSystems::Reset), exit resets before enter resets.
/// The initial state counts as entered, so its resets replace values inserted while building the app.
/// Entities with [`Disabled`] are reset too.
/// Resets of one type in the same phase have no defined order. Ambiguity detection reports them only
/// if their state types differ.
///
/// # Panics
///
/// The `StateTransition` schedule panics if the state was never added to the app.
pub trait StateScopedResetAppExt {
    /// Sets every `C` to its default when exiting the specified `state`.
    fn reset_on_exit<C: Component<Mutability = Mutable> + Default>(
        &mut self,
        state: impl States,
    ) -> &mut Self {
        self.reset_on_exit_with(state, |value: &mut C| *value = C::default())
    }

    /// Sets every `C` to its default when entering the specified `state`.
    fn reset_on_enter<C: Component<Mutability = Mutable> + Default>(
        &mut self,
        state: impl States,
    ) -> &mut Self {
        self.reset_on_enter_with(state, |value: &mut C| *value = C::default())
    }

    /// Calls `reset` on every `C` when exiting the specified `state`.
    fn reset_on_exit_with<C: Component<Mutability = Mutable>>(
        &mut self,
        state: impl States,
        reset: impl Fn(&mut C) + Send + Sync + 'static,
    ) -> &mut Self;

    /// Calls `reset` on every `C` when entering the specified `state`.
    fn reset_on_enter_with<C: Component<Mutability = Mutable>>(
        &mut self,
        state: impl States,
        reset: impl Fn(&mut C) + Send + Sync + 'static,
    ) -> &mut Self;
}

impl StateScopedResetAppExt for SubApp {
    fn reset_on_exit_with<C: Component<Mutability = Mutable>>(
        &mut self,
        state: impl States,
        reset: impl Fn(&mut C) + Send + Sync + 'static,
    ) -> &mut Self {
        add_reset_with(self, state, ResetSystems::Exit, reset);
        self
    }

    fn reset_on_enter_with<C: Component<Mutability = Mutable>>(
        &mut self,
        state: impl States,
        reset: impl Fn(&mut C) + Send + Sync + 'static,
    ) -> &mut Self {
        add_reset_with(self, state, ResetSystems::Enter, reset);
        self
    }
}

impl StateScopedResetAppExt for App {
    fn reset_on_exit_with<C: Component<Mutability = Mutable>>(
        &mut self,
        state: impl States,
        reset: impl Fn(&mut C) + Send + Sync + 'static,
    ) -> &mut Self {
        self.main_mut().reset_on_exit_with(state, reset);
        self
    }

    fn reset_on_enter_with<C: Component<Mutability = Mutable>>(
        &mut self,
        state: impl States,
        reset: impl Fn(&mut C) + Send + Sync + 'static,
    ) -> &mut Self {
        self.main_mut().reset_on_enter_with(state, reset);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{tests::state_transition_ambiguities, StatesPlugin};
    use alloc::{vec, vec::Vec};
    use bevy_ecs::{
        resource::Resource,
        system::{Res, ResMut},
    };
    use bevy_state::prelude::*;

    #[derive(States, Default, Clone, Hash, Eq, PartialEq, Debug)]
    enum Screen {
        #[default]
        Menu,
        Game,
    }

    #[derive(SubStates, Default, Clone, Hash, Eq, PartialEq, Debug)]
    #[source(Screen = Screen::Game)]
    enum Phase {
        #[default]
        Playing,
    }

    #[derive(Resource, Default)]
    struct Score(u32);

    /// Every [`Score`] that [`record`] saw.
    #[derive(Resource, Default)]
    struct Seen(Vec<u32>);

    fn record(score: Res<Score>, mut seen: ResMut<Seen>) {
        seen.0.push(score.0);
    }

    /// An app in [`Screen::Menu`] with a [`Score`] of 7.
    fn app() -> App {
        start(App::new())
    }

    fn start(mut app: App) -> App {
        app.add_plugins(StatesPlugin)
            .init_state::<Screen>()
            .insert_resource(Score(7))
            .init_resource::<Seen>();
        app.update();
        app
    }

    fn set_screen(app: &mut App, screen: Screen) {
        app.world_mut()
            .resource_mut::<NextState<Screen>>()
            .set(screen);
        app.update();
    }

    #[test]
    fn exit_and_enter_resets_run_between_on_exit_and_on_enter() {
        let mut app = app();
        app.reset_on_exit::<Score>(Screen::Menu)
            .reset_on_enter_with(Screen::Game, |score: &mut Score| score.0 += 100)
            .add_systems(OnExit(Screen::Menu), record)
            .add_systems(OnEnter(Screen::Game), record);

        set_screen(&mut app, Screen::Game);

        assert_eq!(app.world().resource::<Seen>().0, vec![7, 100]);
    }

    #[test]
    fn registered_before_the_plugin() {
        let mut app = App::new();
        app.reset_on_enter::<Score>(Screen::Game);
        let mut app = start(app);
        app.add_systems(OnEnter(Screen::Game), record);

        set_screen(&mut app, Screen::Game);

        assert_eq!(app.world().resource::<Seen>().0, vec![0]);
    }

    /// The executor can happen to run unordered systems correctly, so this checks the schedule.
    #[test]
    fn resets_add_no_ambiguities() {
        let mut app = App::new();
        app.add_plugins(StatesPlugin)
            .init_state::<Screen>()
            .reset_on_enter_with(Screen::Game, |score: &mut Score| score.0 = 1)
            .reset_on_enter_with(Screen::Menu, |score: &mut Score| score.0 = 2);
        // Conflicting probes, ambiguous unless exit resets are ordered before enter resets.
        app.add_systems(
            StateTransition,
            (
                (|_: ResMut<Seen>| {}).in_set(ResetSystems::Exit),
                (|_: ResMut<Seen>| {}).in_set(ResetSystems::Enter),
            ),
        );

        assert_eq!(state_transition_ambiguities(&mut app), vec![]);
    }

    #[test]
    fn resets_from_different_state_types_are_ambiguous() {
        let ambiguities = |resets: bool| {
            let mut app = App::new();
            app.add_plugins(StatesPlugin)
                .init_state::<Screen>()
                .add_sub_state::<Phase>();
            if resets {
                app.reset_on_enter::<Score>(Screen::Game)
                    .reset_on_enter::<Score>(Phase::Playing);
            }
            state_transition_ambiguities(&mut app).len()
        };

        // Sub states have ambiguities of their own.
        assert_eq!(ambiguities(true), ambiguities(false) + 1);
    }

    #[test]
    fn same_state_transitions_follow_the_entity_rules() {
        #[derive(Component)]
        struct Health(u32);

        let mut app = app();
        app.reset_on_enter_with(Screen::Menu, |health: &mut Health| health.0 = 100);
        let entity = app.world_mut().spawn((Health(3), Disabled)).id();

        app.world_mut()
            .resource_mut::<NextState<Screen>>()
            .set_if_different(Screen::Menu);
        app.update();
        assert_eq!(app.world().get::<Health>(entity).unwrap().0, 3);

        set_screen(&mut app, Screen::Menu);
        assert_eq!(app.world().get::<Health>(entity).unwrap().0, 100);
    }

    #[test]
    fn removed_resource_stays_removed() {
        let mut app = app();
        app.reset_on_enter::<Score>(Screen::Game);
        app.world_mut().remove_resource::<Score>();

        set_screen(&mut app, Screen::Game);

        assert!(!app.world().contains_resource::<Score>());
    }
}
