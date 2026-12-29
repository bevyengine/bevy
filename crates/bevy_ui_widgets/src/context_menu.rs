//! Context menus: popup menus opened at the pointer by a secondary click, or at a focused element
//! by the menu key or Shift+F10.
//!
//! An entity with [`HasContextMenu`] receives a [`ContextMenuRequest`] when the user asks for its
//! context menu. An observer of that request spawns a [`ContextMenu`], which is a
//! [`MenuPopup`], placed with [`ContextMenu::popover`] and
//! [`PopoverAnchor::Point`](crate::popover::PopoverAnchor::Point) at the requested position. It
//! starts in [`MenuFocusState::Opening`], which focuses its first item. The menu then
//! behaves like any other popup menu: it closes when an item is activated, on ESC, or when focus
//! leaves it, and the popup is despawned. Only one context menu is open at a time, and it also
//! closes when its owner is despawned or its window loses focus. Unless focus has already moved
//! elsewhere, closing gives focus back to the entity that held it once the menu was requested.
//!
//! ```
//! # use bevy_ecs::prelude::*;
//! # use bevy_ui::{widget::Text, UiTargetCamera};
//! # use bevy_ui_widgets::{popover::PopoverAnchor, *};
//! fn open_context_menu(request: On<ContextMenuRequest>, mut commands: Commands) {
//!     let mut popup = commands.spawn((
//!         ContextMenu::new(request.entity),
//!         ContextMenu::popover(),
//!         PopoverAnchor::Point(request.position),
//!         children![(MenuItem, Text::new("Copy"))],
//!     ));
//!     if let Some(hit) = &request.hit {
//!         popup.insert(UiTargetCamera(hit.camera));
//!     }
//! }
//! ```

use bevy_app::{App, Plugin, PreUpdate};
use bevy_camera::{Camera, RenderTarget};
use bevy_ecs::{
    component::Component,
    entity::{ContainsEntity, Entity},
    event::EntityEvent,
    hierarchy::ChildOf,
    lifecycle::{Add, Remove},
    message::MessageReader,
    observer::On,
    query::With,
    reflect::{ReflectComponent, ReflectEvent},
    resource::Resource,
    schedule::{common_conditions::any_with_component, IntoScheduleConfigs},
    system::{Commands, Query, Res, ResMut},
};
use bevy_input::{
    keyboard::{KeyCode, KeyboardInput},
    ButtonInput, ButtonState,
};
use bevy_input_focus::{tab_navigation::NavAction, FocusCause, FocusedInput, InputFocus};
use bevy_math::Vec2;
use bevy_picking::{
    backend::HitData,
    events::{PointerClick, PointerPress},
    pointer::PointerButton,
};
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_ui::{ComputedNode, ComputedUiTargetCamera, UiGlobalTransform, UiScale};
use bevy_window::{PrimaryWindow, WindowFocused};

use crate::{
    popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide},
    MenuAction, MenuEvent, MenuFocusState, MenuPopup,
};

/// Marks an entity that has a context menu.
///
/// A secondary click on it or a descendant, or the menu key or Shift+F10 while it or a descendant
/// has focus, triggers [`ContextMenuRequest`] on it. The closest such entity wins.
#[derive(Component, Debug, Default, Clone, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct HasContextMenu;

/// Asks for the context menu of an entity with [`HasContextMenu`]. Observe it to spawn a
/// [`ContextMenu`].
#[derive(EntityEvent, Clone, Debug, PartialEq, Reflect)]
#[reflect(Event)]
pub struct ContextMenuRequest {
    /// The entity with [`HasContextMenu`].
    pub entity: Entity,
    /// The clicked or focused entity, which is the owner or one of its descendants.
    pub target: Entity,
    /// Where the menu opens, in the UI space of the camera in [`hit`](Self::hit). A keyboard
    /// request on an entity that is not a UI node opens at the origin.
    pub position: Vec2,
    /// For a click, the pointer hit on the target. For a key, a hit on the owner by the camera
    /// whose UI holds it, with no position or normal, or `None` when the owner is not a UI node.
    pub hit: Option<HitData>,
}

/// The [`MenuPopup`] of an open context menu, related to its owner, which holds it in
/// [`OpenContextMenu`].
///
/// Spawning one despawns any other context menu, and the menu closing despawns it. It starts in
/// [`MenuFocusState::Opening`] with [`NavAction::First`] unless another state is given.
#[derive(Component, Debug, Clone, Reflect)]
#[require(MenuPopup, MenuFocusState::Opening(NavAction::First), FocusToRestore)]
#[relationship(relationship_target = OpenContextMenu)]
#[reflect(Component, Clone)]
pub struct ContextMenu {
    /// The entity whose menu this is.
    #[entities]
    pub owner: Entity,
}

/// The open [`ContextMenu`] of an entity. Despawning the entity despawns its menu.
#[derive(Component, Debug, Reflect)]
#[relationship_target(relationship = ContextMenu, linked_spawn)]
#[reflect(Component)]
pub struct OpenContextMenu(Entity);

impl OpenContextMenu {
    /// The [`ContextMenu`] popup.
    pub fn menu(&self) -> Entity {
        self.0
    }
}

impl ContextMenu {
    /// A context menu for `owner`.
    pub fn new(owner: Entity) -> Self {
        Self { owner }
    }

    /// Placements that open the popup below and to the right of its anchor point, flipping to the
    /// left or above it near the window edges.
    pub fn popover() -> Popover {
        let at = |side, align| PopoverPlacement {
            side,
            align,
            gap: 0.0,
        };
        Popover {
            positions: vec![
                at(PopoverSide::Bottom, PopoverAlign::Start),
                at(PopoverSide::Bottom, PopoverAlign::End),
                at(PopoverSide::Top, PopoverAlign::Start),
                at(PopoverSide::Top, PopoverAlign::End),
            ],
            window_margin: 4.0,
        }
    }
}

#[derive(Component, Debug, Default)]
struct FocusToRestore(Option<Entity>);

/// The entity that had focus when the last secondary button press started, before the press could
/// move focus.
#[derive(Resource, Debug, Default)]
struct FocusBeforePress(Option<Entity>);

/// Plugin that adds the observers and systems for [`HasContextMenu`] and [`ContextMenu`].
pub struct ContextMenuPlugin;

impl Plugin for ContextMenuPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<WindowFocused>()
            .init_resource::<FocusBeforePress>()
            .add_systems(
                PreUpdate,
                close_context_menus.run_if(any_with_component::<ContextMenu>),
            )
            .add_observer(context_menu_on_add)
            .add_observer(context_menu_on_remove)
            .add_observer(context_menu_on_menu_event)
            .add_observer(context_menu_on_secondary_press)
            .add_observer(context_menu_on_secondary_click)
            .add_observer(context_menu_on_key);
    }
}

fn inside(entity: Entity, ancestor: Entity, q_parent: &Query<&ChildOf>) -> bool {
    entity == ancestor || q_parent.iter_ancestors(entity).any(|e| e == ancestor)
}

fn context_menu_on_add(
    add: On<Add<ContextMenu>>,
    mut q_menus: Query<(Entity, &mut FocusToRestore), With<ContextMenu>>,
    q_parent: Query<&ChildOf>,
    focus: Option<Res<InputFocus>>,
    mut before_press: ResMut<FocusBeforePress>,
    mut commands: Commands,
) {
    let mut previous = focus
        .as_ref()
        .and_then(|focus| focus.get())
        .or(before_press.0.take());
    for (menu, restore) in &q_menus {
        if menu != add.entity && previous.is_some_and(|entity| inside(entity, menu, &q_parent)) {
            previous = restore.0;
        }
    }
    for (menu, mut restore) in &mut q_menus {
        if menu == add.entity {
            restore.0 = previous;
        } else {
            commands.entity(menu).try_despawn();
        }
    }
}

fn context_menu_on_remove(
    remove: On<Remove<ContextMenu>>,
    q_menus: Query<&FocusToRestore, With<ContextMenu>>,
    q_parent: Query<&ChildOf>,
    q_entities: Query<()>,
    focus: Option<ResMut<InputFocus>>,
) {
    let (Ok(menu), Some(mut focus)) = (q_menus.get(remove.entity), focus) else {
        return;
    };
    if focus
        .get()
        .is_some_and(|entity| inside(entity, remove.entity, &q_parent))
    {
        restore_focus(menu, &q_entities, &mut focus);
    }
}

fn restore_focus(restore: &FocusToRestore, q_entities: &Query<()>, focus: &mut InputFocus) {
    match restore.0.filter(|entity| q_entities.contains(*entity)) {
        Some(entity) => focus.set(entity, FocusCause::Navigated),
        None => focus.clear(),
    }
}

fn context_menu_on_menu_event(
    mut ev: On<MenuEvent>,
    q_menus: Query<&FocusToRestore, With<ContextMenu>>,
    q_entities: Query<()>,
    focus: Option<ResMut<InputFocus>>,
    mut commands: Commands,
) {
    let popup = ev.event_target();
    let Ok(menu) = q_menus.get(popup) else {
        return;
    };
    ev.propagate(false);
    match ev.action {
        MenuAction::CloseAll | MenuAction::CloseSubmenu => {
            commands.entity(popup).try_despawn();
        }
        MenuAction::FocusRoot => {
            if let Some(mut focus) = focus {
                restore_focus(menu, &q_entities, &mut focus);
            }
        }
        MenuAction::Open(_) | MenuAction::Toggle => {}
    }
}

fn context_menu_on_secondary_press(
    press: On<PointerPress>,
    focus: Option<Res<InputFocus>>,
    mut before_press: ResMut<FocusBeforePress>,
) {
    if press.button == PointerButton::Secondary && press.entity == press.original_event_target() {
        before_press.0 = focus.and_then(|focus| focus.get());
    }
}

fn context_menu_on_secondary_click(
    mut click: On<PointerClick>,
    q_target: Query<(), With<HasContextMenu>>,
    q_cameras: Query<&Camera>,
    ui_scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    if click.button != PointerButton::Secondary || !q_target.contains(click.entity) {
        return;
    }
    click.propagate(false);
    let viewport_min = q_cameras
        .get(click.hit.camera)
        .ok()
        .and_then(Camera::logical_viewport_rect)
        .map_or(Vec2::ZERO, |viewport| viewport.min);
    let ui_scale = ui_scale.map_or(1.0, |scale| scale.0);
    commands.trigger(ContextMenuRequest {
        entity: click.entity,
        target: click.original_event_target(),
        position: (click.pointer.position - viewport_min) / ui_scale,
        hit: Some(click.hit.clone()),
    });
}

fn close_context_menus(
    q_menus: Query<(Entity, Option<&ComputedUiTargetCamera>), With<ContextMenu>>,
    q_targets: Query<&RenderTarget>,
    primary_window: Query<Entity, With<PrimaryWindow>>,
    mut focused: MessageReader<WindowFocused>,
    mut commands: Commands,
) {
    let lost_focus: Vec<Entity> = focused
        .read()
        .filter(|focused| !focused.focused)
        .map(|focused| focused.window)
        .collect();
    if lost_focus.is_empty() {
        return;
    }
    let primary_window = primary_window.single().ok();
    for (menu, camera) in &q_menus {
        let window =
            camera
                .and_then(ComputedUiTargetCamera::get)
                .and_then(|camera| match q_targets.get(camera) {
                    Ok(RenderTarget::Window(window)) => window.normalize(primary_window),
                    _ => None,
                });
        if window.is_some_and(|window| lost_focus.contains(&window.entity())) {
            commands.entity(menu).try_despawn();
        }
    }
}

fn context_menu_on_key(
    mut ev: On<FocusedInput<KeyboardInput>>,
    q_target: Query<Option<&ComputedUiTargetCamera>, With<HasContextMenu>>,
    q_node: Query<(&ComputedNode, &UiGlobalTransform)>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut commands: Commands,
) {
    let entity = ev.focused_entity;
    let Ok(camera) = q_target.get(entity) else {
        return;
    };
    let input = &ev.input;
    if input.repeat || input.state != ButtonState::Pressed {
        return;
    }
    let shift =
        keys.is_some_and(|keys| keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]));
    if !(input.key_code == KeyCode::ContextMenu || (input.key_code == KeyCode::F10 && shift)) {
        return;
    }
    ev.propagate(false);
    let target = ev.original_event_target();
    let position = q_node.get(target).or_else(|_| q_node.get(entity)).map_or(
        Vec2::ZERO,
        |(node, transform)| {
            let size = node.size();
            (transform.translation + Vec2::new(-0.5 * size.x, 0.5 * size.y))
                * node.inverse_scale_factor
        },
    );
    commands.trigger(ContextMenuRequest {
        entity,
        target,
        position,
        hit: camera
            .and_then(ComputedUiTargetCamera::get)
            .map(|camera| HitData::new(camera, 0.0, None, None)),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        popover::{PopoverAnchor, PopoverPlugin},
        Activate, MenuItem, MenuPlugin,
    };
    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_camera::visibility::InheritedVisibility;
    use bevy_camera::{
        ComputedCameraValues, NormalizedRenderTarget, RenderTarget, RenderTargetInfo, Viewport,
    };
    use bevy_input::{keyboard::Key, InputPlugin};
    use bevy_input_focus::{
        pointer_focus::PointerFocusPlugin, tab_navigation::TabIndex, InputDispatchPlugin,
        InputFocusPlugin,
    };
    use bevy_math::{Rect, UVec2, Vec3};
    use bevy_picking::{
        events::{Pointer, PointerPress, PointerRelease},
        pointer::{Location, PointerId},
    };
    use bevy_ui::{px, Node, UiPlugin, UiTargetCamera};
    use bevy_window::{Window, WindowRef};
    use core::time::Duration;

    const SIZE: UVec2 = UVec2::new(400, 300);
    const POPUP: Vec2 = Vec2::new(100.0, 80.0);

    #[derive(Resource, Default)]
    struct Activated(Vec<Entity>);

    #[derive(Resource, Default)]
    struct Spawned(Option<(Entity, Entity)>, Vec<ContextMenuRequest>);

    fn spawn_menu(
        request: On<ContextMenuRequest>,
        mut spawned: ResMut<Spawned>,
        mut commands: Commands,
    ) {
        let mut popup = commands.spawn((
            ContextMenu::new(request.entity),
            ContextMenu::popover(),
            PopoverAnchor::Point(request.position),
            Node {
                width: px(POPUP.x),
                height: px(POPUP.y),
                ..Default::default()
            },
            InheritedVisibility::VISIBLE,
        ));
        if let Some(hit) = &request.hit {
            popup.insert(UiTargetCamera(hit.camera));
        }
        let popup = popup.id();
        let item = commands.spawn((MenuItem, TabIndex(0), ChildOf(popup))).id();
        spawned.0 = Some((popup, item));
        spawned.1.push(request.event().clone());
    }

    struct Fixture {
        app: App,
        window: Entity,
        camera: Entity,
        target: Entity,
        row: Entity,
        other: Entity,
        plain: Entity,
        scene_owner: Entity,
    }

    fn fixture() -> Fixture {
        fixture_with(1.0, None)
    }

    fn camera(viewport: Option<Viewport>, window: WindowRef) -> (Camera, RenderTarget) {
        (
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size: SIZE,
                        scale_factor: 1.0,
                    }),
                    ..Default::default()
                },
                viewport,
                ..Default::default()
            },
            RenderTarget::Window(window),
        )
    }

    fn fixture_with(ui_scale: f32, viewport: Option<Viewport>) -> Fixture {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            bevy_transform::TransformPlugin,
            bevy_text::TextPlugin,
            UiPlugin,
            InputPlugin,
            InputFocusPlugin,
            InputDispatchPlugin,
            PointerFocusPlugin,
            MenuPlugin,
            ContextMenuPlugin,
            PopoverPlugin,
        ))
        .init_asset::<bevy_image::Image>()
        .init_asset::<bevy_image::TextureAtlasLayout>()
        .init_resource::<bevy_picking::hover::HoverMap>()
        .init_resource::<bevy_picking::events::PointerState>()
        .add_message::<bevy_picking::pointer::PointerInput>()
        .add_message::<bevy_picking::backend::PointerHits>()
        .init_resource::<bevy_time::Time<bevy_time::Real>>()
        .init_resource::<Activated>()
        .init_resource::<Spawned>()
        .add_observer(spawn_menu)
        .add_observer(|activate: On<Activate>, mut activated: ResMut<Activated>| {
            activated.0.push(activate.entity);
        });
        app.insert_resource(UiScale(ui_scale));
        let world = app.world_mut();
        let window = world.spawn((Window::default(), PrimaryWindow)).id();
        let camera = world.spawn(camera(viewport, WindowRef::Primary)).id();
        let root = world
            .spawn((
                UiTargetCamera(camera),
                Node {
                    width: px(SIZE.x),
                    height: px(SIZE.y),
                    ..Default::default()
                },
            ))
            .id();
        let target = world
            .spawn((
                HasContextMenu,
                TabIndex(0),
                Node {
                    width: px(SIZE.x / 2),
                    height: px(SIZE.y),
                    padding: px(20).into(),
                    align_items: bevy_ui::AlignItems::FlexStart,
                    ..Default::default()
                },
                ChildOf(root),
            ))
            .id();
        let row = world
            .spawn((
                TabIndex(0),
                Node {
                    width: px(100),
                    height: px(30),
                    ..Default::default()
                },
                ChildOf(target),
            ))
            .id();
        let other = world
            .spawn((
                HasContextMenu,
                TabIndex(0),
                Node {
                    width: px(SIZE.x / 2),
                    height: px(SIZE.y),
                    ..Default::default()
                },
                ChildOf(root),
            ))
            .id();
        let plain = world
            .spawn((
                HasContextMenu,
                UiTargetCamera(camera),
                Node {
                    width: px(50),
                    height: px(50),
                    ..Default::default()
                },
            ))
            .id();
        let scene_owner = world.spawn(HasContextMenu).id();
        // Nothing propagates visibility here, and hidden entities can't be focused.
        for entity in [target, row, other, plain] {
            world
                .entity_mut(entity)
                .insert(InheritedVisibility::VISIBLE);
        }
        world
            .resource_mut::<InputFocus>()
            .set(target, FocusCause::Navigated);
        app.update();
        Fixture {
            app,
            window,
            camera,
            target,
            row,
            other,
            plain,
            scene_owner,
        }
    }

    fn pointer(position: Vec2) -> Pointer {
        Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: SIZE.x,
                    height: SIZE.y,
                },
                position,
            },
        )
    }

    fn click(f: &mut Fixture, target: Entity, button: PointerButton, position: Vec2) {
        let camera = f
            .app
            .world()
            .get::<ComputedUiTargetCamera>(target)
            .and_then(ComputedUiTargetCamera::get)
            .unwrap_or(f.camera);
        let hit = HitData::new(camera, 0.0, None, None);
        click_with_hit(f, target, button, position, hit);
    }

    fn click_with_hit(
        f: &mut Fixture,
        target: Entity,
        button: PointerButton,
        position: Vec2,
        hit: HitData,
    ) {
        let world = f.app.world_mut();
        world.trigger(PointerPress {
            entity: target,
            pointer: pointer(position),
            button,
            hit: hit.clone(),
            count: 1,
        });
        world.flush();
        world.trigger(PointerClick {
            entity: target,
            pointer: pointer(position),
            button,
            hit: hit.clone(),
            duration: Duration::from_millis(10),
            count: 1,
        });
        world.flush();
        world.trigger(PointerRelease {
            entity: target,
            pointer: pointer(position),
            button,
            hit,
        });
        f.app.update();
    }

    fn right_click(f: &mut Fixture, target: Entity, position: Vec2) {
        click(f, target, PointerButton::Secondary, position);
    }

    fn press_key(f: &mut Fixture, key_code: KeyCode, logical_key: Key) {
        let window = f.window;
        f.app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
            timestamp: Duration::default(),
        });
        f.app.update();
    }

    fn focus(f: &mut Fixture, entity: Entity) {
        f.app
            .world_mut()
            .resource_mut::<InputFocus>()
            .set(entity, FocusCause::Navigated);
        f.app.update();
    }

    fn focused(f: &Fixture) -> Option<Entity> {
        f.app.world().resource::<InputFocus>().get()
    }

    fn spawned(f: &Fixture) -> (Entity, Entity) {
        f.app.world().resource::<Spawned>().0.unwrap()
    }

    fn request(f: &Fixture) -> ContextMenuRequest {
        f.app
            .world()
            .resource::<Spawned>()
            .1
            .last()
            .unwrap()
            .clone()
    }

    fn is_open(f: &Fixture, popup: Entity) -> bool {
        f.app.world().get_entity(popup).is_ok()
    }

    fn menu_count(f: &mut Fixture) -> usize {
        let world = f.app.world_mut();
        world.query::<&ContextMenu>().iter(world).count()
    }

    fn popup_rect(f: &Fixture) -> Rect {
        let (popup, _) = spawned(f);
        let world = f.app.world();
        let center = world.get::<UiGlobalTransform>(popup).unwrap().translation;
        Rect::from_center_size(center, world.get::<ComputedNode>(popup).unwrap().size())
    }

    fn anchor(f: &Fixture) -> PopoverAnchor {
        let (popup, _) = spawned(f);
        *f.app.world().get::<PopoverAnchor>(popup).unwrap()
    }

    #[test]
    fn secondary_click_opens_the_menu_below_and_right_of_the_pointer() {
        let mut f = fixture();
        let target = f.target;

        right_click(&mut f, target, Vec2::new(140.0, 130.0));

        let (popup, item) = spawned(&f);
        assert_eq!(
            f.app.world().get::<ContextMenu>(popup).unwrap().owner,
            target
        );
        assert!(f.app.world().entity(popup).contains::<MenuPopup>());
        assert_eq!(popup_rect(&f).min, Vec2::new(140.0, 130.0));
        assert_eq!(focused(&f), Some(item));
        assert_eq!(request(&f).target, target);
    }

    #[test]
    fn menu_stays_inside_the_window_at_each_corner() {
        let max = SIZE.as_vec2() - Vec2::splat(10.0);
        for corner in [
            Vec2::splat(10.0),
            Vec2::new(max.x, 10.0),
            Vec2::new(10.0, max.y),
            max,
        ] {
            let mut f = fixture();
            let other = f.other;

            right_click(&mut f, other, corner);

            let rect = popup_rect(&f);
            assert_eq!(rect.size(), POPUP);
            let x = if corner.x > 200.0 {
                rect.max.x
            } else {
                rect.min.x
            };
            let y = if corner.y > 150.0 {
                rect.max.y
            } else {
                rect.min.y
            };
            assert_eq!(Vec2::new(x, y), corner, "corner {corner}");
        }
    }

    #[test]
    fn a_focus_state_given_at_spawn_overrides_focusing_the_first_item() {
        let mut f = fixture();
        let target = f.target;
        let world = f.app.world_mut();
        let popup = world
            .spawn((
                ContextMenu::new(target),
                MenuFocusState::Opening(NavAction::Last),
            ))
            .id();
        world.spawn((MenuItem, TabIndex(0), ChildOf(popup)));
        let last = world.spawn((MenuItem, TabIndex(0), ChildOf(popup))).id();

        f.app.update();

        assert_eq!(focused(&f), Some(last));
    }

    #[test]
    fn primary_click_does_not_open_a_menu() {
        let mut f = fixture();
        let target = f.target;

        click(
            &mut f,
            target,
            PointerButton::Primary,
            Vec2::new(40.0, 30.0),
        );

        assert!(f.app.world().resource::<Spawned>().0.is_none());
    }

    #[test]
    fn escape_closes_the_menu_and_focuses_the_entity_that_was_right_clicked() {
        let mut f = fixture();
        let other = f.other;
        right_click(&mut f, other, Vec2::new(240.0, 30.0));
        let (popup, _) = spawned(&f);

        press_key(&mut f, KeyCode::Escape, Key::Escape);

        assert!(!is_open(&f, popup));
        assert_eq!(focused(&f), Some(other));
    }

    #[test]
    fn escape_after_right_clicking_an_unfocusable_entity_restores_the_earlier_focus() {
        let mut f = fixture();
        let (target, plain) = (f.target, f.plain);
        right_click(&mut f, plain, Vec2::new(20.0, 20.0));

        press_key(&mut f, KeyCode::Escape, Key::Escape);

        assert_eq!(menu_count(&mut f), 0);
        assert_eq!(focused(&f), Some(target));
    }

    #[test]
    fn focus_moving_outside_closes_the_menu() {
        let mut f = fixture();
        let (target, other) = (f.target, f.other);
        right_click(&mut f, target, Vec2::new(40.0, 30.0));
        let (popup, _) = spawned(&f);

        focus(&mut f, other);

        assert!(!is_open(&f, popup));
        assert_eq!(focused(&f), Some(other));
    }

    #[test]
    fn opening_a_second_menu_closes_the_first() {
        let mut f = fixture();
        let (target, other) = (f.target, f.other);
        right_click(&mut f, target, Vec2::new(40.0, 30.0));
        let (first, _) = spawned(&f);

        right_click(&mut f, other, Vec2::new(240.0, 30.0));
        let (second, _) = spawned(&f);

        assert!(!is_open(&f, first));
        assert!(is_open(&f, second));
        assert_eq!(menu_count(&mut f), 1);

        press_key(&mut f, KeyCode::Escape, Key::Escape);
        assert_eq!(focused(&f), Some(other));
    }

    #[test]
    fn replacing_a_menu_keeps_the_focus_from_before_the_first() {
        let mut f = fixture();
        let (target, plain) = (f.target, f.plain);
        right_click(&mut f, plain, Vec2::new(20.0, 20.0));
        let (first, _) = spawned(&f);

        right_click(&mut f, plain, Vec2::new(30.0, 30.0));

        assert!(!is_open(&f, first));
        assert_eq!(menu_count(&mut f), 1);
        press_key(&mut f, KeyCode::Escape, Key::Escape);
        assert_eq!(focused(&f), Some(target));
    }

    #[test]
    fn activating_an_item_closes_the_menu_and_activates_it() {
        let mut f = fixture();
        let target = f.target;
        right_click(&mut f, target, Vec2::new(40.0, 30.0));
        let (popup, item) = spawned(&f);

        click(&mut f, item, PointerButton::Primary, Vec2::new(50.0, 40.0));

        assert_eq!(f.app.world().resource::<Activated>().0, vec![item]);
        assert!(!is_open(&f, popup));
        assert_eq!(focused(&f), Some(target));
    }

    #[test]
    fn menu_key_opens_the_menu_at_the_focused_entity() {
        let mut f = fixture();
        let other = f.other;
        focus(&mut f, other);

        press_key(&mut f, KeyCode::ContextMenu, Key::ContextMenu);

        let (popup, _) = spawned(&f);
        assert_eq!(
            f.app.world().get::<ContextMenu>(popup).unwrap().owner,
            other
        );
        let rect = popup_rect(&f);
        assert_eq!(rect.min.x, SIZE.x as f32 / 2.0);
        assert_eq!(rect.max.y, SIZE.y as f32);
    }

    #[test]
    fn shift_f10_opens_the_menu() {
        let mut f = fixture();
        let other = f.other;
        focus(&mut f, other);

        press_key(&mut f, KeyCode::F10, Key::F10);
        assert!(f.app.world().resource::<Spawned>().0.is_none());

        press_key(&mut f, KeyCode::ShiftLeft, Key::Shift);
        press_key(&mut f, KeyCode::F10, Key::F10);

        let (popup, _) = spawned(&f);
        assert_eq!(
            f.app.world().get::<ContextMenu>(popup).unwrap().owner,
            other
        );
    }

    #[test]
    fn menu_key_on_a_focused_descendant_opens_at_the_descendant() {
        let mut f = fixture();
        let (target, row) = (f.target, f.row);
        focus(&mut f, row);

        press_key(&mut f, KeyCode::ContextMenu, Key::ContextMenu);

        let request = request(&f);
        assert_eq!((request.entity, request.target), (target, row));
        assert_eq!(anchor(&f), PopoverAnchor::Point(Vec2::new(20.0, 50.0)));
    }

    #[test]
    fn secondary_click_on_a_descendant_names_it_as_the_target() {
        let mut f = fixture();
        let (target, row) = (f.target, f.row);

        right_click(&mut f, row, Vec2::new(30.0, 30.0));

        let request = request(&f);
        assert_eq!((request.entity, request.target), (target, row));
        assert_eq!(anchor(&f), PopoverAnchor::Point(Vec2::new(30.0, 30.0)));
        press_key(&mut f, KeyCode::Escape, Key::Escape);
        assert_eq!(focused(&f), Some(row));
    }

    #[test]
    fn menu_opens_at_the_pointer_with_a_ui_scale() {
        let mut f = fixture_with(2.0, None);
        let target = f.target;

        right_click(&mut f, target, Vec2::new(40.0, 30.0));

        assert_eq!(anchor(&f), PopoverAnchor::Point(Vec2::new(20.0, 15.0)));
        assert_eq!(popup_rect(&f).min, Vec2::new(40.0, 30.0));
    }

    #[test]
    fn menu_opens_at_the_pointer_in_a_camera_viewport() {
        let mut f = fixture_with(
            1.0,
            Some(Viewport {
                physical_position: UVec2::new(100, 50),
                physical_size: UVec2::new(300, 250),
                ..Default::default()
            }),
        );
        let target = f.target;

        right_click(&mut f, target, Vec2::new(140.0, 80.0));

        assert_eq!(anchor(&f), PopoverAnchor::Point(Vec2::new(40.0, 30.0)));
        assert_eq!(popup_rect(&f).min, Vec2::new(40.0, 30.0));
    }

    #[test]
    fn owner_that_is_not_a_ui_node_opens_in_the_ui_of_the_camera_that_picked_it() {
        let mut f = fixture_with(2.0, None);
        let (owner, camera) = (f.scene_owner, f.camera);

        right_click(&mut f, owner, Vec2::new(40.0, 30.0));

        let request = request(&f);
        assert_eq!(request.hit.map(|hit| hit.camera), Some(camera));
        assert_eq!(request.position, Vec2::new(20.0, 15.0));
        assert_eq!(popup_rect(&f).min, Vec2::new(40.0, 30.0));
    }

    #[test]
    fn secondary_click_passes_the_pointer_hit_on() {
        let mut f = fixture();
        let (owner, camera) = (f.scene_owner, f.camera);
        let hit = HitData::new(camera, 3.0, Some(Vec3::new(1.0, 2.0, 3.0)), Some(Vec3::Y));

        click_with_hit(
            &mut f,
            owner,
            PointerButton::Secondary,
            Vec2::new(40.0, 30.0),
            hit.clone(),
        );

        assert_eq!(request(&f).hit, Some(hit));
    }

    #[test]
    fn menu_key_request_has_a_hit_from_the_camera_of_the_owner() {
        let mut f = fixture();
        let (other, camera) = (f.other, f.camera);
        focus(&mut f, other);

        press_key(&mut f, KeyCode::ContextMenu, Key::ContextMenu);

        assert_eq!(request(&f).hit, Some(HitData::new(camera, 0.0, None, None)));
    }

    #[test]
    fn menu_key_on_an_owner_outside_the_ui_has_no_hit() {
        let mut f = fixture();
        let owner = f.scene_owner;
        focus(&mut f, owner);

        press_key(&mut f, KeyCode::ContextMenu, Key::ContextMenu);

        let request = request(&f);
        assert_eq!(request.entity, owner);
        assert_eq!(request.hit, None);
        assert_eq!(request.position, Vec2::ZERO);
    }

    #[test]
    fn menu_opens_in_the_ui_of_a_second_camera() {
        let mut f = fixture();
        let world = f.app.world_mut();
        let second = world.spawn(camera(None, WindowRef::Primary)).id();
        let owner = world
            .spawn((
                HasContextMenu,
                UiTargetCamera(second),
                Node {
                    width: px(SIZE.x),
                    height: px(SIZE.y),
                    ..Default::default()
                },
            ))
            .id();
        f.app.update();

        right_click(&mut f, owner, Vec2::new(40.0, 30.0));

        let (popup, _) = spawned(&f);
        assert_eq!(request(&f).hit.map(|hit| hit.camera), Some(second));
        assert_eq!(
            f.app
                .world()
                .get::<ComputedUiTargetCamera>(popup)
                .and_then(ComputedUiTargetCamera::get),
            Some(second)
        );
        assert_eq!(popup_rect(&f).min, Vec2::new(40.0, 30.0));
    }

    #[test]
    fn owner_holds_its_open_menu_until_the_menu_closes() {
        let mut f = fixture();
        let other = f.other;
        right_click(&mut f, other, Vec2::new(240.0, 30.0));
        let (popup, _) = spawned(&f);

        assert_eq!(
            f.app
                .world()
                .get::<OpenContextMenu>(other)
                .map(OpenContextMenu::menu),
            Some(popup)
        );

        press_key(&mut f, KeyCode::Escape, Key::Escape);

        assert!(f.app.world().get::<OpenContextMenu>(other).is_none());
    }

    #[test]
    fn despawning_the_owner_closes_the_menu_and_restores_focus() {
        let mut f = fixture();
        let (target, plain) = (f.target, f.plain);
        right_click(&mut f, plain, Vec2::new(20.0, 20.0));
        let (popup, _) = spawned(&f);

        f.app.world_mut().entity_mut(plain).despawn();
        f.app.update();

        assert!(!is_open(&f, popup));
        assert_eq!(focused(&f), Some(target));
    }

    #[test]
    fn a_window_losing_focus_closes_the_menu_and_restores_focus() {
        let mut f = fixture();
        let (other, window) = (f.other, f.window);
        right_click(&mut f, other, Vec2::new(240.0, 30.0));
        let (popup, _) = spawned(&f);

        f.app.world_mut().write_message(WindowFocused {
            window,
            focused: false,
        });
        f.app.update();

        assert!(!is_open(&f, popup));
        assert_eq!(focused(&f), Some(other));
    }

    #[test]
    fn another_window_losing_focus_leaves_the_menu_open() {
        let mut f = fixture();
        let first = f.window;
        let world = f.app.world_mut();
        let second = world.spawn(Window::default()).id();
        let camera = world.spawn(camera(None, WindowRef::Entity(second))).id();
        let owner = world
            .spawn((
                HasContextMenu,
                UiTargetCamera(camera),
                Node {
                    width: px(SIZE.x),
                    height: px(SIZE.y),
                    ..Default::default()
                },
            ))
            .id();
        f.app.update();
        right_click(&mut f, owner, Vec2::new(40.0, 30.0));
        let (popup, _) = spawned(&f);

        f.app.world_mut().write_message(WindowFocused {
            window: first,
            focused: false,
        });
        f.app.update();
        assert!(is_open(&f, popup));

        f.app.world_mut().write_message(WindowFocused {
            window: second,
            focused: false,
        });
        f.app.update();
        assert!(!is_open(&f, popup));
    }

    #[test]
    fn a_window_that_lost_focus_before_the_menu_opened_does_not_close_it() {
        let mut f = fixture();
        let (other, window) = (f.other, f.window);
        f.app.world_mut().write_message(WindowFocused {
            window,
            focused: false,
        });
        f.app.update();

        right_click(&mut f, other, Vec2::new(240.0, 30.0));
        let (popup, _) = spawned(&f);
        f.app.update();
        f.app.update();

        assert!(is_open(&f, popup));
    }
}
