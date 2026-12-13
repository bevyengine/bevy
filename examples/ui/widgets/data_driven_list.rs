//! Demonstrates a data-driven list widget with a live ELO leaderboard.

use core::cmp::Ordering;

use bevy::{
    math::ops,
    prelude::*,
    ui::UiSystems,
    ui_widgets::diff::{
        apply_diff_with, filter_with_res, from_resource, run_diff, sort_with_res, DefaultDiffFeed,
        DiffFeed, DiffFilter, DiffHandler, DiffItem, DiffOp, DiffPlan, DiffSlot, DiffSort,
        RemoveAction, UpdateAction,
    },
};

const YEAR_SECONDS: f32 = 1.0;
const ROW_HEIGHT: f32 = 36.0;
const ROW_GAP: f32 = 6.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + ROW_GAP;
const FADE_OUT_SECONDS: f32 = 0.35;
const BADGES: &[&str] = &[
    "[FOX]", "[OCT]", "[OWL]", "[WLF]", "[LIO]", "[FRG]", "[BEE]", "[SHK]", "[DRG]", "[EGL]",
];

fn main() {
    let mut app = App::new();
    app.add_plugins(DefaultPlugins)
        .init_resource::<Leaderboard>()
        .add_systems(Startup, showcase.spawn())
        .add_systems(
            Update,
            (
                advance_year,
                update_status_text,
                animate_fade_out,
                animate_slides,
            ),
        )
        .add_systems(
            Update,
            from_resource(|lb: &Leaderboard| lb.players.clone())
                .pipe(filter_with_res::<Leaderboard, _>())
                .pipe(sort_with_res::<Leaderboard, _>())
                .pipe(run_diff::<Player>())
                .after(advance_year)
                .run_if(resource_changed::<Leaderboard>),
        )
        .add_systems(
            PostUpdate,
            (
                apply_diff_with::<LeaderboardSlot, Player, _>(LeaderboardHandler),
                inspect_diff,
            )
                .chain()
                .before(UiSystems::Prepare),
        );
    app.run();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Elo,
    Age,
    Id,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterBy {
    All,
    Under30,
    HighElo,
}

#[derive(Resource)]
struct Leaderboard {
    players: Vec<Player>,
    next_id: u32,
    year: u32,
    paused: bool,
    sort: SortBy,
    filter: FilterBy,
}

impl Default for Leaderboard {
    fn default() -> Self {
        let mut lb = Self {
            players: Vec::new(),
            next_id: 1,
            year: 1,
            paused: false,
            sort: SortBy::Elo,
            filter: FilterBy::All,
        };
        for _ in 0..8 {
            lb.spawn_player();
        }
        lb
    }
}

impl Leaderboard {
    fn step_year(&mut self) {
        self.year += 1;
        for p in &mut self.players {
            p.age += 1;
            p.evolve_elo();
        }
        self.players.retain(|p| p.age < p.retirement_age());

        // ~50% chance to spawn a new player each year (or guarantee at least 3 players)
        if self.players.len() < 3 || hash(self.year ^ self.next_id) % 100 < 50 {
            self.spawn_player();
        }
    }

    fn spawn_player(&mut self) {
        let id = self.next_id;
        self.next_id += 1;
        let h = hash(id ^ self.year.wrapping_mul(2654435761));
        let badge = BADGES[(h as usize) % BADGES.len()];
        self.players.push(Player {
            id,
            name: format!("{badge} Player #{id}"),
            age: 18 + (h % 8),
            elo: 1150 + ((h >> 8) % 350) as i32,
        });
    }
}

#[derive(Clone)]
struct Player {
    id: u32,
    name: String,
    age: u32,
    elo: i32,
}

impl Player {
    fn retirement_age(&self) -> u32 {
        28 + (hash(self.id) % 15)
    }

    fn evolve_elo(&mut self) {
        let seed = hash(self.id);
        let delta = match self.id % 3 {
            0 => 15 + (seed % 25) as i32, // steadily improves
            1 => {
                // oscillates up and down
                let phase = (self.age as f32 + (seed % 10) as f32) * 0.9;
                (ops::sin(phase) * 45.0) as i32
            }
            _ => -10 - (seed % 20) as i32, // declines over time
        };
        self.elo = (self.elo + delta).clamp(600, 2800);
    }
}

impl DiffItem for Player {
    type Id = u32;
    fn id(&self) -> &Self::Id {
        &self.id
    }
    fn content_eq(&self, other: &Self) -> bool {
        self.age == other.age && self.elo == other.elo && self.name == other.name
    }
}

fn hash(mut x: u32) -> u32 {
    x = x.wrapping_mul(0x45d9f3b);
    x = (x ^ (x >> 16)).wrapping_mul(0x45d9f3b);
    x ^ (x >> 16)
}

struct YearTimer(Timer);

impl Default for YearTimer {
    fn default() -> Self {
        Self(Timer::from_seconds(YEAR_SECONDS, TimerMode::Repeating))
    }
}

fn advance_year(time: Res<Time>, mut timer: Local<YearTimer>, mut lb: ResMut<Leaderboard>) {
    if !lb.paused && timer.0.tick(time.delta()).just_finished() {
        lb.step_year();
    }
}

impl DiffFilter<Player> for Leaderboard {
    fn matches(&self, player: &Player) -> bool {
        match self.filter {
            FilterBy::All => true,
            FilterBy::Under30 => player.age < 30,
            FilterBy::HighElo => player.elo >= 1400,
        }
    }
}

impl DiffSort<Player> for Leaderboard {
    fn compare(&self, a: &Player, b: &Player) -> Ordering {
        match self.sort {
            SortBy::Elo => b.elo.cmp(&a.elo).then(a.id.cmp(&b.id)),
            SortBy::Age => a.age.cmp(&b.age).then(a.id.cmp(&b.id)),
            SortBy::Id => a.id.cmp(&b.id),
        }
    }
}

#[derive(Component, Default, Clone)]
struct StatusText;

fn update_status_text(lb: Res<Leaderboard>, mut text: Query<&mut Text, With<StatusText>>) {
    if !lb.is_changed() {
        return;
    }
    let state = if lb.paused { "Paused" } else { "Playing" };
    let sort = match lb.sort {
        SortBy::Elo => "ELO",
        SortBy::Age => "Age",
        SortBy::Id => "ID",
    };
    let filter = match lb.filter {
        FilterBy::All => "All",
        FilterBy::Under30 => "<30",
        FilterBy::HighElo => "1400+",
    };
    for mut t in &mut text {
        t.0 = format!(
            "Year {} | {state} | Sort: {sort} | Filter: {filter}",
            lb.year
        );
    }
}

#[derive(Component, Default, Clone)]
struct DiffHudText;

#[derive(Component)]
struct Pinned;

fn inspect_diff(
    feeds: Query<&DiffFeed<Player>, (With<DefaultDiffFeed>, Changed<DiffFeed<Player>>)>,
    mut hud: Query<&mut Text, With<DiffHudText>>,
) {
    for feed in &feeds {
        if let DiffPlan::Edit(ops) = feed.plan() {
            let (mut ins, mut rem, mut upd, mut mov) = (0, 0, 0, 0);
            for op in ops {
                match op {
                    DiffOp::Insert { .. } => ins += 1,
                    DiffOp::Remove { .. } => rem += 1,
                    DiffOp::Update { .. } => upd += 1,
                    DiffOp::Move { .. } => mov += 1,
                }
            }
            for mut t in &mut hud {
                t.0 = format!(
                    "Last diff:   +{ins} ins   |   -{rem} rem   |   ~{upd} upd   |   ^{mov} mov"
                );
            }
        }
    }
}

#[derive(Component, Default, Clone)]
#[require(DiffSlot)]
struct LeaderboardSlot;

fn age_color(age: u32) -> Color {
    let t = ((age.saturating_sub(18)) as f32 / 24.0).clamp(0.0, 1.0);
    Color::srgb(0.10 + 0.28 * t, 0.16 - 0.06 * t, 0.28 - 0.18 * t)
}

fn format_player(player: &Player) -> String {
    format!(
        "{:<16} | Age: {:>2} | ELO: {:>4}",
        player.name, player.age, player.elo
    )
}

#[derive(Component)]
struct FadeOut {
    timer: Timer,
    base_bg: Color,
}

#[derive(Component)]
struct SlideOffset(f32);

struct LeaderboardHandler;

impl DiffHandler<Player> for LeaderboardHandler {
    fn insert(&mut self, item: &Player, _world: &World, commands: &mut Commands) -> Entity {
        commands.spawn_scene(player_row(item)).id()
    }

    fn update(
        &mut self,
        entity: Entity,
        _old: &Player,
        new: &Player,
        _world: &World,
        commands: &mut Commands,
    ) -> UpdateAction {
        commands.entity(entity).insert((
            Text::new(format_player(new)),
            BackgroundColor(age_color(new.age)),
        ));
        UpdateAction::Keep
    }

    fn remove(&mut self, entity: Entity, world: &World, commands: &mut Commands) -> RemoveAction {
        let base_bg = world
            .get::<BackgroundColor>(entity)
            .map_or(Color::srgb(0.2, 0.2, 0.2), |bg| bg.0);
        commands
            .entity(entity)
            .remove::<(Pinned, Outline, SlideOffset)>()
            .insert((
                UiTransform::default(),
                FadeOut {
                    timer: Timer::from_seconds(FADE_OUT_SECONDS, TimerMode::Once),
                    base_bg,
                },
                Pickable::IGNORE,
            ));
        RemoveAction::Retain
    }

    fn moved(
        &mut self,
        entity: Entity,
        old_index: usize,
        new_index: usize,
        world: &World,
        commands: &mut Commands,
    ) {
        let existing = world.get::<SlideOffset>(entity).map_or(0.0, |s| s.0);
        let offset = existing + (old_index as f32 - new_index as f32) * ROW_STRIDE;
        commands.entity(entity).insert((
            SlideOffset(offset),
            UiTransform::from_translation(Val2::px(0.0, offset)),
        ));
    }
}

fn animate_fade_out(
    time: Res<Time>,
    mut commands: Commands,
    mut rows: Query<(
        Entity,
        &mut FadeOut,
        &mut Node,
        &mut BackgroundColor,
        &mut TextColor,
    )>,
) {
    for (entity, mut fade, mut node, mut bg, mut text_color) in &mut rows {
        fade.timer.tick(time.delta());
        if fade.timer.is_finished() {
            commands.entity(entity).despawn();
            continue;
        }
        let remaining = 1.0 - fade.timer.fraction();
        bg.0 = fade.base_bg.with_alpha(remaining);
        text_color.0 = Color::WHITE.with_alpha(remaining);
        node.height = px(ROW_HEIGHT * remaining);
    }
}

fn animate_slides(
    time: Res<Time>,
    mut commands: Commands,
    mut rows: Query<(Entity, &mut SlideOffset, &mut UiTransform)>,
) {
    let decay = ops::exp(-12.0 * time.delta_secs());
    for (entity, mut slide, mut transform) in &mut rows {
        slide.0 *= decay;
        if slide.0.abs() < 0.5 {
            transform.translation = Val2::ZERO;
            commands.entity(entity).remove::<SlideOffset>();
        } else {
            transform.translation.y = px(slide.0);
        }
    }
}

fn player_row(player: &Player) -> impl Scene + use<> {
    bsn! {
        Node {
            width: percent(100.),
            height: px(ROW_HEIGHT),
            padding: UiRect::horizontal(px(12.)),
            display: Display::Flex,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            overflow: Overflow::clip(),
        }
        BackgroundColor({age_color(player.age)})
        Text({format_player(player)})
        on(
            |click: On<PointerClick>,
             mut commands: Commands,
             pinned: Query<(), With<Pinned>>| {
                let e = click.event_target();
                if pinned.contains(e) {
                    commands.entity(e).remove::<(Pinned, Outline)>();
                } else {
                    commands
                        .entity(e)
                        .insert((Pinned, Outline::new(px(2.), px(0.), Color::WHITE)));
                }
            },
        )
    }
}

fn action_button(label: &'static str, action: fn(&mut Leaderboard)) -> impl SceneList {
    bsn_list! {
        Node {
            padding: UiRect::axes(px(12.), px(6.)),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        BackgroundColor(Color::srgb(0.2, 0.24, 0.32))
        on(move |_: On<PointerClick>, mut lb: ResMut<Leaderboard>| {
            action(&mut lb);
        })
        Children [
            Text({label.to_string()})
        ]
    }
}

fn showcase() -> impl SceneList {
    bsn_list! {
        Camera2d
        --
        Node {
            width: percent(100),
            height: percent(100),
            padding: UiRect::all(px(24)),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            row_gap: px(12),
        }
        BackgroundColor(Color::srgb(0.06, 0.07, 0.09))
        Children [
            Node {
                display: Display::Flex,
                align_items: AlignItems::Center,
                column_gap: px(12),
            }
            Children [
                {action_button("Play", |lb| lb.paused = false)}
                --
                {action_button("Pause", |lb| lb.paused = true)}
                --
                {action_button("+1 Year", Leaderboard::step_year)}
                --
                StatusText
                Text("Year 1 | Playing | Sort: ELO | Filter: All")
            ]
            --
            Node {
                display: Display::Flex,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Text("Sort:")
                --
                {action_button("ELO", |lb| lb.sort = SortBy::Elo)}
                --
                {action_button("Age", |lb| lb.sort = SortBy::Age)}
                --
                {action_button("ID", |lb| lb.sort = SortBy::Id)}
                --
                Text("  Filter:")
                --
                {action_button("All", |lb| lb.filter = FilterBy::All)}
                --
                {action_button("<30", |lb| lb.filter = FilterBy::Under30)}
                --
                {action_button("1400+", |lb| lb.filter = FilterBy::HighElo)}
            ]
            --
            DiffHudText
            Text("Last diff: (initial) | click any row to pin")
            --
            Node {
                width: px(640),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(ROW_GAP),
            }
            Children [
                Node {
                    width: percent(100.),
                    height: px(28.),
                    padding: UiRect::horizontal(px(12.)),
                    align_items: AlignItems::Center,
                }
                BackgroundColor(Color::srgb(0.14, 0.16, 0.22))
                Text("Player           | Age    | ELO")
                --
                LeaderboardSlot
                --
                Node {
                    width: percent(100.),
                    height: px(28.),
                    padding: UiRect::horizontal(px(12.)),
                    align_items: AlignItems::Center,
                }
                BackgroundColor(Color::srgb(0.10, 0.11, 0.15))
                Text("Static footer — click any row above to pin")
            ]
        ]
    }
}
