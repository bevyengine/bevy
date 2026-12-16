//! The inspector state that is kept between runs of an app.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use bevy_ecs::{
    change_detection::{DetectChanges, DetectChangesMut},
    component::Components,
    entity::Entity,
    query::{Added, Changed, With},
    reflect::{AppTypeRegistry, ReflectResource},
    resource::{IsResource, Resource},
    schedule::SystemSet,
    system::{In, Query, Res, ResMut},
    world::Ref,
};
use bevy_math::Vec2;
use bevy_platform::collections::HashMap;
use bevy_reflect::{prelude::ReflectDefault, Reflect};
#[cfg(feature = "bevy_settings")]
use bevy_settings::{ReflectSettingsGroup, SettingsGroup};
use bevy_ui::{UiScale, UiTransform, Val, Val2};
use bevy_ui_widgets::DockTree;
use bevy_window::{PrimaryWindow, Window};

use crate::{
    details_panel::{CollapseState, ComponentKey, DetailsCollapsed},
    entity_tree::EntityTreeFilter,
    overlay::{OverlayDock, OverlayToolbar, TOOLBAR_LEFT_PERCENT, TOOLBAR_TOP},
    resource_list::ResourceListFilter,
    InspectableEntity, InspectorSelection, InspectorSource, InspectorSources,
};

/// The inspector state that is kept between runs of an app.
///
/// The inspector restores this state when the app starts and records changes to it as they
/// happen. Names saved in an earlier run that no longer match a type or a panel are ignored.
///
/// To save it between runs, enable the `bevy_settings` feature and add `SettingsPlugin`. Without
/// the `reflect_auto_register` feature, add it after the inspector's plugins, which register this
/// type. The inspector then saves it to `inspector.toml` in the app's settings directory a moment
/// after each change.
#[derive(Resource, Reflect, Default, Clone, Debug, PartialEq)]
#[reflect(Resource, Default, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bevy_settings", derive(SettingsGroup))]
#[cfg_attr(feature = "bevy_settings", reflect(SettingsGroup))]
#[cfg_attr(
    feature = "bevy_settings",
    settings_group(group = "inspector", file = "inspector")
)]
pub struct InspectorSettings {
    /// How far the overlay toolbar was dragged from where it starts, in logical pixels.
    pub toolbar_offset: Vec2,
    /// The [`EntityTreeFilter`] query.
    pub entity_filter: String,
    /// The [`ResourceListFilter`] query.
    pub resource_filter: String,
    /// The keys of the overlay dock panels whose tabs are active in their groups.
    pub active_panels: Vec<String>,
    /// The type path of the selected resource, or empty if no resource is selected.
    pub selected_resource: String,
    /// The states chosen in [`DetailsCollapsed::chosen`], by component type path.
    pub collapsed: HashMap<String, CollapseState>,
}

/// The systems that record changes in the [`InspectorSettings`].
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RecordSettings;

/// The type path of a resource to select once it exists, unless something else is selected
/// first.
#[derive(Resource, Debug, Default)]
pub(crate) struct PendingResourceSelection(Option<String>);

/// Copies the saved filters and collapse choices of the [`InspectorSettings`] into the
/// inspector, and sets the saved resource as the pending selection.
pub(crate) fn restore_settings(
    settings: Res<InspectorSettings>,
    mut entity_filter: ResMut<EntityTreeFilter>,
    mut resource_filter: ResMut<ResourceListFilter>,
    mut collapsed: ResMut<DetailsCollapsed>,
    mut pending: ResMut<PendingResourceSelection>,
) {
    if !settings.entity_filter.is_empty() {
        entity_filter.set_if_neq(EntityTreeFilter(settings.entity_filter.clone()));
    }
    if !settings.resource_filter.is_empty() {
        resource_filter.set_if_neq(ResourceListFilter(settings.resource_filter.clone()));
    }
    for (path, state) in &settings.collapsed {
        collapsed
            .chosen
            .insert(ComponentKey::from(path.as_str()), *state);
    }
    if !settings.selected_resource.is_empty() {
        pending.0 = Some(settings.selected_resource.clone());
    }
}

/// Records the filters and the collapse choices in the [`InspectorSettings`].
///
/// Collapse choices are added to the saved ones, which stay saved when the inspector forgets
/// them. Choices for components that are not named by a type path are not saved.
pub(crate) fn record_settings(
    entity_filter: Res<EntityTreeFilter>,
    resource_filter: Res<ResourceListFilter>,
    collapsed: Res<DetailsCollapsed>,
    mut settings: ResMut<InspectorSettings>,
) {
    if entity_filter.is_changed() && settings.entity_filter != entity_filter.0 {
        settings.entity_filter = entity_filter.0.clone();
    }
    if resource_filter.is_changed() && settings.resource_filter != resource_filter.0 {
        settings.resource_filter = resource_filter.0.clone();
    }
    if collapsed.is_changed() {
        let changed: Vec<(&str, CollapseState)> = collapsed
            .chosen
            .iter()
            .map(|(key, state)| (&*key.0, *state))
            .filter(|(path, state)| {
                path.contains("::") && settings.collapsed.get(*path) != Some(state)
            })
            .collect();
        for (path, state) in changed {
            settings.collapsed.insert(path.to_string(), state);
        }
    }
}

/// Selects the pending resource once it exists, and records the type path of the selected
/// resource in the [`InspectorSettings`].
///
/// The pending resource is only looked for while the inspector is `shown`, and is dropped when
/// something else is selected.
pub(crate) fn track_resource_selection(
    In(shown): In<bool>,
    mut pending: ResMut<PendingResourceSelection>,
    mut selection: ResMut<InspectorSelection>,
    mut settings: ResMut<InspectorSettings>,
    sources: Res<InspectorSources>,
    registry: Res<AppTypeRegistry>,
    components: &Components,
    resources: Query<(Entity, &IsResource)>,
) {
    let local = sources.sources.contains(&InspectorSource::Local);
    if let Some(path) = &pending.0 {
        if selection.0.is_none() {
            if shown
                && local
                && let Some(entity) = resource_entity(path, &registry, components, &resources)
            {
                selection.0 = Some(InspectableEntity::new(entity, InspectorSource::Local));
                pending.0 = None;
            }
            return;
        }
        pending.0 = None;
    }
    if !selection.is_changed() {
        return;
    }
    let path = selection
        .0
        .as_ref()
        .filter(|selection| selection.source == InspectorSource::Local)
        .and_then(|selection| resources.get(selection.entity).ok())
        .and_then(|(_, resource)| {
            let type_id = components
                .get_info(resource.resource_component_id())?
                .type_id()?;
            Some(
                registry
                    .read()
                    .get(type_id)?
                    .type_info()
                    .type_path()
                    .to_string(),
            )
        })
        .unwrap_or_default();
    if settings.selected_resource != path {
        settings.selected_resource = path;
    }
}

fn resource_entity(
    path: &str,
    registry: &AppTypeRegistry,
    components: &Components,
    resources: &Query<(Entity, &IsResource)>,
) -> Option<Entity> {
    let type_id = registry.read().get_with_type_path(path)?.type_id();
    let id = components.get_id(type_id)?;
    resources
        .iter()
        .find(|(_, resource)| resource.resource_component_id() == id)
        .map(|(entity, _)| entity)
}

/// The smallest part of the overlay toolbar, in logical pixels, that stays inside the window
/// when its offset is restored.
const TOOLBAR_KEPT_IN_VIEW: f32 = 24.0;

/// Moves a newly spawned overlay toolbar to the offset in the [`InspectorSettings`], kept inside
/// the primary window. An offset that is not finite is ignored.
pub(crate) fn restore_toolbar_offset(
    settings: Res<InspectorSettings>,
    mut toolbars: Query<&mut UiTransform, Added<OverlayToolbar>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
) {
    for mut transform in &mut toolbars {
        let mut offset = settings.toolbar_offset;
        if !offset.is_finite() {
            offset = Vec2::ZERO;
        }
        if let Ok(window) = windows.single() {
            let scale = ui_scale.as_ref().map_or(1.0, |scale| scale.0);
            let size = window.size() / scale;
            let start = Vec2::new(size.x * TOOLBAR_LEFT_PERCENT / 100.0, TOOLBAR_TOP);
            let min = -start;
            let max = (size - start - TOOLBAR_KEPT_IN_VIEW).max(min);
            offset = offset.clamp(min, max);
        }
        transform.translation = Val2::px(offset.x, offset.y);
    }
}

/// Records the offset of the overlay toolbar in the [`InspectorSettings`] when it is dragged.
///
/// The offset set by [`restore_toolbar_offset`] when the toolbar spawns is not recorded.
pub(crate) fn record_toolbar_offset(
    toolbars: Query<(&UiTransform, Ref<OverlayToolbar>), Changed<UiTransform>>,
    mut settings: ResMut<InspectorSettings>,
) {
    for (transform, toolbar) in &toolbars {
        if toolbar.is_added() {
            continue;
        }
        let (Val::Px(x), Val::Px(y)) = (transform.translation.x, transform.translation.y) else {
            continue;
        };
        let offset = Vec2::new(x, y);
        if settings.toolbar_offset != offset {
            settings.toolbar_offset = offset;
        }
    }
}

/// Makes the tabs of the panels in `active` the active tabs of their groups.
pub(crate) fn activate_panels(tree: &mut DockTree, active: &[String]) {
    for key in active {
        if let Some((group, tab)) = tree.find_panel(key) {
            tree.set_active(group, tab).ok();
        }
    }
}

/// Records the active tabs of the overlay dock in the [`InspectorSettings`].
pub(crate) fn record_active_panels(
    docks: Query<&DockTree, (With<OverlayDock>, Changed<DockTree>)>,
    mut settings: ResMut<InspectorSettings>,
) {
    for tree in &docks {
        let active: Vec<String> = tree
            .leaves()
            .filter_map(|(_, leaf)| Some(leaf.active_tab()?.panel.as_str().to_string()))
            .collect();
        if settings.active_panels != active {
            settings.active_panels = active;
        }
    }
}

#[cfg(feature = "bevy_settings")]
pub(crate) fn save_settings(mut commands: bevy_ecs::system::Commands) {
    commands.queue(bevy_settings::SaveSettingsDeferred::default());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{details_panel::InspectorDetailsBody, entity_tree::InspectorUi, InspectorPlugin};
    use bevy_app::App;
    use bevy_reflect::{
        serde::{TypedReflectDeserializer, TypedReflectSerializer},
        PartialReflect, TypePath,
    };
    use serde::de::DeserializeSeed;

    #[derive(Resource, Reflect, Default)]
    #[reflect(Resource, Default)]
    struct Tuning {
        speed: f32,
    }

    fn test_app(settings: InspectorSettings) -> App {
        let mut app = crate::inspector_test_app();
        app.add_plugins((bevy_time::TimePlugin, InspectorPlugin));
        app.register_type::<Tuning>()
            .register_type::<InspectorSettings>();
        app.insert_resource(settings);
        app
    }

    fn show_inspector(app: &mut App) {
        app.world_mut().spawn((InspectorUi, InspectorDetailsBody));
    }

    fn tuning_entity(app: &App) -> Entity {
        let id = app.world().component_id::<Tuning>().unwrap();
        app.world().resource_entities().get(id).unwrap()
    }

    fn select(app: &mut App, entity: Entity) {
        app.world_mut().resource_mut::<InspectorSelection>().0 =
            Some(InspectableEntity::new(entity, InspectorSource::Local));
        app.update();
    }

    fn selection(app: &App) -> Option<Entity> {
        app.world()
            .resource::<InspectorSelection>()
            .0
            .as_ref()
            .map(|selection| selection.entity)
    }

    fn settings(app: &App) -> &InspectorSettings {
        app.world().resource::<InspectorSettings>()
    }

    #[test]
    fn filters_and_collapse_choices_are_restored_when_the_app_starts() {
        let mut app = test_app(InspectorSettings {
            entity_filter: "camera".into(),
            resource_filter: "time".into(),
            collapsed: [(Tuning::type_path().into(), CollapseState::Collapsed)].into(),
            ..Default::default()
        });
        app.update();

        let world = app.world();
        assert_eq!(world.resource::<EntityTreeFilter>().0, "camera");
        assert_eq!(world.resource::<ResourceListFilter>().0, "time");
        assert_eq!(
            world.resource::<DetailsCollapsed>().chosen[Tuning::type_path()],
            CollapseState::Collapsed
        );
    }

    #[test]
    fn filter_and_collapse_changes_are_recorded() {
        let mut app = test_app(InspectorSettings::default());
        app.update();

        app.world_mut().resource_mut::<EntityTreeFilter>().0 = "player".into();
        app.world_mut().resource_mut::<ResourceListFilter>().0 = "tun".into();
        let mut collapsed = app.world_mut().resource_mut::<DetailsCollapsed>();
        collapsed
            .chosen
            .insert(Tuning::type_path().into(), CollapseState::Expanded);
        collapsed
            .chosen
            .insert("ComponentId(42)".into(), CollapseState::Collapsed);
        app.update();

        let settings = settings(&app);
        assert_eq!(settings.entity_filter, "player");
        assert_eq!(settings.resource_filter, "tun");
        assert_eq!(
            settings.collapsed,
            [(Tuning::type_path().into(), CollapseState::Expanded)].into()
        );
    }

    #[test]
    fn a_saved_resource_is_selected_once_the_inspector_is_shown() {
        let mut app = test_app(InspectorSettings {
            selected_resource: Tuning::type_path().into(),
            ..Default::default()
        });
        app.init_resource::<Tuning>();
        app.update();
        assert_eq!(selection(&app), None);

        show_inspector(&mut app);
        app.update();
        assert_eq!(selection(&app), Some(tuning_entity(&app)));
        assert_eq!(settings(&app).selected_resource, Tuning::type_path());
    }

    #[test]
    fn a_saved_resource_inserted_later_is_selected_when_it_appears() {
        let mut app = test_app(InspectorSettings {
            selected_resource: Tuning::type_path().into(),
            ..Default::default()
        });
        show_inspector(&mut app);
        app.update();
        app.update();
        assert_eq!(selection(&app), None);
        assert_eq!(settings(&app).selected_resource, Tuning::type_path());

        app.init_resource::<Tuning>();
        app.update();
        assert_eq!(selection(&app), Some(tuning_entity(&app)));
    }

    #[test]
    fn a_selection_made_first_wins_over_the_saved_resource() {
        let mut app = test_app(InspectorSettings {
            selected_resource: Tuning::type_path().into(),
            ..Default::default()
        });
        app.init_resource::<Tuning>();
        let entity = app.world_mut().spawn_empty().id();
        app.update();
        select(&mut app, entity);
        show_inspector(&mut app);
        app.update();

        assert_eq!(selection(&app), Some(entity));
        assert_eq!(settings(&app).selected_resource, "");
    }

    #[test]
    fn saved_names_of_missing_types_are_ignored() {
        let mut app = test_app(InspectorSettings {
            selected_resource: "gone::Settings".into(),
            collapsed: [("gone::Component".into(), CollapseState::Expanded)].into(),
            active_panels: alloc::vec!["gone.panel".into()],
            ..Default::default()
        });
        show_inspector(&mut app);
        app.update();
        app.update();
        assert_eq!(selection(&app), None);

        app.init_resource::<Tuning>();
        let tuning = tuning_entity(&app);
        select(&mut app, tuning);
        assert_eq!(settings(&app).selected_resource, Tuning::type_path());
    }

    #[test]
    fn selecting_a_resource_records_its_type_path_and_selecting_an_entity_clears_it() {
        let mut app = test_app(InspectorSettings::default());
        app.init_resource::<Tuning>();
        app.update();

        let tuning = tuning_entity(&app);
        select(&mut app, tuning);
        assert_eq!(settings(&app).selected_resource, Tuning::type_path());

        let entity = app.world_mut().spawn_empty().id();
        select(&mut app, entity);
        assert_eq!(settings(&app).selected_resource, "");
    }

    #[test]
    fn settings_round_trip_through_toml() {
        let mut app = test_app(InspectorSettings::default());
        app.update();
        let settings = InspectorSettings {
            toolbar_offset: Vec2::new(120.0, -4.5),
            entity_filter: "camera".into(),
            resource_filter: String::new(),
            active_panels: alloc::vec!["inspector.resources".into()],
            selected_resource: Tuning::type_path().into(),
            collapsed: [(Tuning::type_path().into(), CollapseState::Collapsed)].into(),
        };
        let registry = app.world().resource::<AppTypeRegistry>().read();

        let serializer = TypedReflectSerializer::new(&settings, &registry);
        let value = toml::Value::try_from(serializer).unwrap();
        let table = value.as_table().unwrap();
        assert_eq!(
            table["collapsed"][Tuning::type_path()].as_str(),
            Some("Collapsed")
        );
        assert_eq!(
            table["selected_resource"].as_str(),
            Some(Tuning::type_path())
        );

        let registration = registry
            .get(core::any::TypeId::of::<InspectorSettings>())
            .unwrap();
        let restored = TypedReflectDeserializer::new(registration, &registry)
            .deserialize(value.clone())
            .unwrap();
        let mut copy = InspectorSettings::default();
        copy.apply(&*restored);
        assert_eq!(copy, settings);
    }

    #[cfg(feature = "bevy_settings")]
    #[test]
    fn settings_are_saved_in_their_own_file() {
        let app = test_app(InspectorSettings::default());
        let registry = app.world().resource::<AppTypeRegistry>().read();
        let group = registry
            .get(core::any::TypeId::of::<InspectorSettings>())
            .and_then(|registration| registration.data::<ReflectSettingsGroup>())
            .unwrap();
        assert_eq!(group.settings_group_name(), "inspector");
        assert_eq!(group.settings_source(), Some("inspector"));
    }

    #[test]
    fn collapse_choices_stay_saved_when_the_inspector_forgets_them() {
        let mut app = test_app(InspectorSettings::default());
        app.update();

        app.world_mut()
            .resource_mut::<DetailsCollapsed>()
            .chosen
            .insert(Tuning::type_path().into(), CollapseState::Collapsed);
        app.update();
        app.world_mut()
            .resource_mut::<DetailsCollapsed>()
            .chosen
            .clear();
        app.update();

        assert_eq!(
            settings(&app).collapsed,
            [(Tuning::type_path().into(), CollapseState::Collapsed)].into()
        );
    }

    #[test]
    fn collapse_choices_for_types_this_app_does_not_register_are_saved() {
        let mut app = test_app(InspectorSettings::default());
        app.update();

        let mut collapsed = app.world_mut().resource_mut::<DetailsCollapsed>();
        collapsed
            .chosen
            .insert("remote_app::Thing".into(), CollapseState::Collapsed);
        collapsed
            .chosen
            .insert("#entity".into(), CollapseState::Collapsed);
        app.update();

        assert_eq!(
            settings(&app).collapsed,
            [("remote_app::Thing".into(), CollapseState::Collapsed)].into()
        );
    }
}
