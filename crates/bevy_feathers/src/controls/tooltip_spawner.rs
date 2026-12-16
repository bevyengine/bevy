use alloc::sync::Arc;

use bevy_app::{App, Plugin, PostUpdate};
use bevy_ecs::{
    change_detection::{DetectChanges, Ref, Tick},
    component::Component,
    entity::Entity,
    hierarchy::Children,
    lifecycle::RemovedComponents,
    observer::On,
    query::With,
    schedule::IntoScheduleConfigs,
    system::{Commands, Query, SystemChangeTick},
    world::World,
};
use bevy_log::warn;
use bevy_scene::{prelude::*, CommandsSceneExt, WorldSceneExt};
use bevy_ui::{prelude::AccessibleLabel, UiSystems, UiTargetCamera};
use bevy_ui_widgets::{popover::PopoverArrow, HideTooltip, ShowTooltip, Tooltip, TooltipPopup};

use crate::{controls::FeathersTooltip, display::caption};

/// Rich content shown in place of the [`Tooltip`] text, which stays as the plain text version.
#[derive(Component, Clone)]
pub struct FeathersTooltipContent {
    /// Called with the entity that has the tooltip each time the tooltip is shown, and again when
    /// this component or the [`Tooltip`] changes while it is shown.
    pub builder: Arc<dyn Fn(Entity, &World) -> Box<dyn SceneList> + Send + Sync>,
}

impl FeathersTooltipContent {
    /// Content built by calling `scene` with the tooltip's entity and the world.
    pub fn new<S: SceneList>(scene: impl Fn(Entity, &World) -> S + Send + Sync + 'static) -> Self {
        Self {
            builder: Arc::new(move |owner, world| Box::new(scene(owner, world))),
        }
    }
}

#[derive(Component, Clone, Copy, Debug)]
struct FeathersTooltipOwner {
    owner: Entity,
    built: Tick,
}

fn caption_of(world: &World, owner: Entity) -> Option<Box<dyn SceneList>> {
    let tooltip = world.get::<Tooltip>(owner)?;
    if let Some(content) = world.get::<FeathersTooltipContent>(owner) {
        return Some((content.builder)(owner, world));
    }
    let text = match &tooltip.text {
        Some(text) => text.clone(),
        None => world
            .get::<AccessibleLabel>(owner)
            .map(|label| label.0.clone())
            .unwrap_or_default(),
    };
    Some(Box::new(bsn_list! { @caption(text) }))
}

fn spawn_feathers_tooltip(
    show: On<ShowTooltip>,
    world: &World,
    q_spawned: Query<Entity, With<FeathersTooltipOwner>>,
    ticks: SystemChangeTick,
    mut commands: Commands,
) {
    for spawned in q_spawned.iter() {
        commands.entity(spawned).despawn();
    }
    let owner = show.entity;
    let Some(side) = world.get::<Tooltip>(owner).map(|tooltip| tooltip.side) else {
        return;
    };
    let Some(caption) = caption_of(world, owner) else {
        return;
    };
    let mut popup = commands.spawn_scene(bsn! {
        @FeathersTooltip {
            @caption: {caption},
            @side: {side},
        }
    });
    popup.insert((
        show.anchor,
        FeathersTooltipOwner {
            owner,
            built: ticks.this_run(),
        },
    ));
    if let Some(camera) = show.camera {
        popup.insert(UiTargetCamera(camera));
    }
}

fn despawn_feathers_tooltip(
    hide: On<HideTooltip>,
    q_spawned: Query<(Entity, &FeathersTooltipOwner)>,
    mut commands: Commands,
) {
    for (spawned, owner) in q_spawned.iter() {
        if owner.owner == hide.entity {
            commands.entity(spawned).despawn();
        }
    }
}

fn rebuild_content(world: &mut World, popup: Entity, owner: Entity, built: Tick) {
    let Some(caption) = caption_of(world, owner) else {
        return;
    };
    let old: Vec<Entity> = world
        .get::<Children>(popup)
        .map(|children| {
            children
                .iter()
                .copied()
                .filter(|child| !world.entity(*child).contains::<PopoverArrow>())
                .collect()
        })
        .unwrap_or_default();
    match world.spawn_scene_list(caption) {
        Ok(spawned) => {
            for child in old {
                world.despawn(child);
            }
            if let Ok(mut popup) = world.get_entity_mut(popup) {
                if let Some(mut owner) = popup.get_mut::<FeathersTooltipOwner>() {
                    owner.built = built;
                }
                popup.add_children(&spawned);
            }
        }
        Err(error) => warn!("Could not update a tooltip: {error}"),
    }
}

fn refresh_changed_content(
    q_spawned: Query<(Entity, &FeathersTooltipOwner, &TooltipPopup)>,
    q_owner: Query<(Ref<Tooltip>, Option<Ref<FeathersTooltipContent>>)>,
    mut removed: RemovedComponents<FeathersTooltipContent>,
    ticks: SystemChangeTick,
    mut commands: Commands,
) {
    let removed: Vec<Entity> = removed.read().collect();
    for (popup, owner, tooltip_popup) in q_spawned.iter() {
        let Ok((tooltip, content)) = q_owner.get(owner.owner) else {
            continue;
        };
        if tooltip_popup.side != tooltip.side {
            commands.entity(popup).insert(TooltipPopup {
                side: tooltip.side,
                ..*tooltip_popup
            });
        }
        let since_built = |changed: Tick| changed.is_newer_than(owner.built, ticks.this_run());
        let refresh = since_built(tooltip.last_changed())
            || content
                .as_ref()
                .is_some_and(|content| since_built(content.last_changed()))
            || removed.contains(&owner.owner);
        if !refresh {
            continue;
        }
        let owner = owner.owner;
        let built = ticks.this_run();
        commands.queue(move |world: &mut World| rebuild_content(world, popup, owner, built));
    }
}

/// Plugin that shows a [`FeathersTooltip`] for each [`Tooltip`] that the headless tooltip logic
/// decides to show.
pub struct FeathersTooltipPlugin;

impl Plugin for FeathersTooltipPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(spawn_feathers_tooltip)
            .add_observer(despawn_feathers_tooltip)
            .add_systems(
                PostUpdate,
                refresh_changed_content.before(UiSystems::Prepare),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_ecs::hierarchy::Children;
    use bevy_math::Vec2;
    use bevy_scene::ScenePlugin;
    use bevy_ui::widget::Text;
    use bevy_ui_widgets::popover::PopoverAnchor;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            ScenePlugin,
            FeathersTooltipPlugin,
        ));
        app.init_asset::<bevy_text::Font>();
        app
    }

    fn popups(app: &mut App) -> Vec<(Entity, PopoverAnchor)> {
        app.world_mut()
            .query_filtered::<(Entity, &PopoverAnchor), With<FeathersTooltip>>()
            .iter(app.world())
            .map(|(entity, anchor)| (entity, *anchor))
            .collect()
    }

    fn texts(app: &App, popup: Entity) -> Vec<String> {
        app.world()
            .get::<Children>(popup)
            .unwrap()
            .iter()
            .filter_map(|child| app.world().get::<Text>(*child))
            .map(|text| text.0.clone())
            .collect()
    }

    #[test]
    fn show_spawns_one_popup_and_hide_despawns_it() {
        let mut app = app();
        let first = app.world_mut().spawn(Tooltip::new("Cut")).id();
        let second = app.world_mut().spawn(Tooltip::new("Copy")).id();

        app.world_mut().trigger(ShowTooltip {
            entity: first,
            anchor: PopoverAnchor::Entity(first),
            camera: None,
        });
        app.update();
        let shown = popups(&mut app);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].1, PopoverAnchor::Entity(first));
        assert_eq!(texts(&app, shown[0].0), vec!["Cut".to_string()]);

        app.world_mut().trigger(ShowTooltip {
            entity: second,
            anchor: PopoverAnchor::Entity(second),
            camera: None,
        });
        app.update();
        let shown = popups(&mut app);
        assert_eq!(shown.len(), 1);
        assert_eq!(texts(&app, shown[0].0), vec!["Copy".to_string()]);

        app.world_mut().trigger(HideTooltip { entity: first });
        app.update();
        assert_eq!(popups(&mut app).len(), 1);
        app.world_mut().trigger(HideTooltip { entity: second });
        app.update();
        assert!(popups(&mut app).is_empty());
    }

    fn show(app: &mut App, owner: Entity) {
        app.world_mut().trigger(ShowTooltip {
            entity: owner,
            anchor: PopoverAnchor::Entity(owner),
            camera: None,
        });
        app.update();
    }

    fn shown_texts(app: &mut App) -> Vec<String> {
        let shown = popups(app);
        assert_eq!(shown.len(), 1);
        texts(app, shown[0].0)
    }

    #[test]
    fn rich_content_replaces_the_text() {
        let mut app = app();
        let owner = app
            .world_mut()
            .spawn((
                Tooltip::new("Title. Body"),
                FeathersTooltipContent::new(|_, _| {
                    bsn_list! {
                        Text("Title")
                        --
                        Text("Body")
                    }
                }),
            ))
            .id();
        show(&mut app, owner);
        assert_eq!(
            shown_texts(&mut app),
            vec!["Title".to_string(), "Body".to_string()]
        );
    }

    fn popup(app: &mut App) -> Entity {
        let shown = popups(app);
        assert_eq!(shown.len(), 1);
        shown[0].0
    }

    #[test]
    fn text_change_updates_the_shown_popup_in_place() {
        let mut app = app();
        let owner = app.world_mut().spawn(Tooltip::new("Save")).id();
        show(&mut app, owner);
        let first = popup(&mut app);
        app.world_mut().get_mut::<Tooltip>(owner).unwrap().text = Some("Saved".into());
        app.update();
        assert_eq!(popup(&mut app), first);
        assert_eq!(shown_texts(&mut app), vec!["Saved".to_string()]);
    }

    #[test]
    fn popup_follows_rich_content_changes_while_shown() {
        let mut app = app();
        let owner = app.world_mut().spawn(Tooltip::new("Plain")).id();
        show(&mut app, owner);
        let first = popup(&mut app);
        assert_eq!(shown_texts(&mut app), vec!["Plain".to_string()]);

        app.world_mut()
            .entity_mut(owner)
            .insert(FeathersTooltipContent::new(
                |_, _| bsn_list! { Text("Rich") },
            ));
        app.update();
        assert_eq!(shown_texts(&mut app), vec!["Rich".to_string()]);

        app.world_mut()
            .entity_mut(owner)
            .remove::<FeathersTooltipContent>();
        app.update();
        assert_eq!(shown_texts(&mut app), vec!["Plain".to_string()]);
        assert_eq!(popup(&mut app), first);
    }

    #[test]
    fn a_change_to_text_and_content_together_builds_the_content_once() {
        use core::sync::atomic::{AtomicUsize, Ordering};

        let builds = Arc::new(AtomicUsize::new(0));
        let content = |builds: &Arc<AtomicUsize>, text: &'static str| {
            let builds = builds.clone();
            FeathersTooltipContent::new(move |_, _| {
                builds.fetch_add(1, Ordering::Relaxed);
                bsn_list! { Text(text) }
            })
        };
        let mut app = app();
        let owner = app
            .world_mut()
            .spawn((Tooltip::new("One"), content(&builds, "One")))
            .id();
        app.update();
        show(&mut app, owner);
        let first = popup(&mut app);
        assert_eq!(builds.load(Ordering::Relaxed), 1);

        app.world_mut().get_mut::<Tooltip>(owner).unwrap().text = Some("Two".into());
        app.world_mut()
            .entity_mut(owner)
            .insert(content(&builds, "Two"));
        app.update();
        app.update();
        assert_eq!(builds.load(Ordering::Relaxed), 2);
        assert_eq!(popup(&mut app), first);
        assert_eq!(shown_texts(&mut app), vec!["Two".to_string()]);
    }

    #[test]
    fn hide_after_owner_despawn_removes_the_popup() {
        let mut app = app();
        let owner = app.world_mut().spawn(Tooltip::new("Cut")).id();
        app.world_mut().trigger(ShowTooltip {
            entity: owner,
            anchor: PopoverAnchor::Entity(owner),
            camera: None,
        });
        app.update();
        app.world_mut().entity_mut(owner).despawn();
        app.world_mut().trigger(HideTooltip { entity: owner });
        app.update();
        assert!(popups(&mut app).is_empty());
    }

    #[derive(Component)]
    struct Count(u32);

    #[test]
    fn content_is_built_from_the_owner_state_each_time_it_shows() {
        let mut app = app();
        let owner = app
            .world_mut()
            .spawn((
                Tooltip::new("Count"),
                Count(1),
                FeathersTooltipContent::new(|owner, world: &World| {
                    let count = world.get::<Count>(owner).map_or(0, |count| count.0);
                    let label = format!("Count {count}");
                    bsn_list! { Text(label) }
                }),
            ))
            .id();
        show(&mut app, owner);
        assert_eq!(shown_texts(&mut app), vec!["Count 1".to_string()]);

        app.world_mut().trigger(HideTooltip { entity: owner });
        app.world_mut().get_mut::<Count>(owner).unwrap().0 = 2;
        show(&mut app, owner);
        assert_eq!(shown_texts(&mut app), vec!["Count 2".to_string()]);
    }

    #[test]
    fn a_tooltip_without_text_shows_the_accessible_label() {
        let mut app = app();
        let owner = app
            .world_mut()
            .spawn((Tooltip::default(), AccessibleLabel::new("Save")))
            .id();
        show(&mut app, owner);
        assert_eq!(shown_texts(&mut app), vec!["Save".to_string()]);
    }

    #[test]
    fn popup_targets_the_camera_from_the_show_event() {
        let mut app = app();
        let camera = app.world_mut().spawn_empty().id();
        let owner = app.world_mut().spawn(Tooltip::new("Cut")).id();
        app.world_mut().trigger(ShowTooltip {
            entity: owner,
            anchor: PopoverAnchor::Point(Vec2::new(10.0, 20.0)),
            camera: Some(camera),
        });
        app.update();
        let popup = popup(&mut app);
        assert_eq!(
            app.world()
                .get::<UiTargetCamera>(popup)
                .map(|target| target.0),
            Some(camera)
        );
        assert_eq!(
            app.world().get::<PopoverAnchor>(popup),
            Some(&PopoverAnchor::Point(Vec2::new(10.0, 20.0)))
        );
    }
}
