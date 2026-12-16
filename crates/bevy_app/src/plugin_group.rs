use crate::{App, AppError, Plugin};
use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use bevy_utils::{TypeIdHashMap, TypeIdHashMapEntry as Entry};
use core::any::TypeId;
use log::{debug, warn};

/// A macro for generating a well-documented [`PluginGroup`] from a list of [`Plugin`] paths.
///
/// Every plugin must implement the [`Default`] trait.
///
/// # Example
///
/// ```
/// # use bevy_app::*;
/// #
/// # mod velocity {
/// #     use bevy_app::*;
/// #     #[derive(Default)]
/// #     pub struct VelocityPlugin;
/// #     impl Plugin for VelocityPlugin { fn build(&self, _: &mut App) {} }
/// # }
/// #
/// # mod collision {
/// #     pub mod capsule {
/// #         use bevy_app::*;
/// #         #[derive(Default)]
/// #         pub struct CapsuleCollisionPlugin;
/// #         impl Plugin for CapsuleCollisionPlugin { fn build(&self, _: &mut App) {} }
/// #     }
/// # }
/// #
/// # #[derive(Default)]
/// # pub struct TickratePlugin;
/// # impl Plugin for TickratePlugin { fn build(&self, _: &mut App) {} }
/// #
/// # #[derive(Default)]
/// # pub struct LatePlugin;
/// # impl Plugin for LatePlugin { fn build(&self, _: &mut App) {} }
/// #
/// # pub fn bullet_time_plugin(_: &mut App) {}
/// #
/// # mod features {
/// #   use bevy_app::*;
/// #   #[derive(Default)]
/// #   pub struct ForcePlugin;
/// #   impl Plugin for ForcePlugin { fn build(&self, _: &mut App) {} }
/// #
/// #   pub fn force_debug_plugin(_: &mut App) {}
/// # }
/// #
/// # mod web {
/// #   use bevy_app::*;
/// #   #[derive(Default)]
/// #   pub struct WebCompatibilityPlugin;
/// #   impl Plugin for WebCompatibilityPlugin { fn build(&self, _: &mut App) {} }
/// # }
/// #
/// # mod audio {
/// #   use bevy_app::*;
/// #   #[derive(Default)]
/// #   pub struct AudioPlugins;
/// #   impl PluginGroup for AudioPlugins {
/// #     fn build(self) -> PluginGroupBuilder {
/// #       PluginGroupBuilder::start::<Self>()
/// #     }
/// #   }
/// # }
/// #
/// # mod internal {
/// #   use bevy_app::*;
/// #   #[derive(Default)]
/// #   pub struct InternalPlugin;
/// #   impl Plugin for InternalPlugin { fn build(&self, _: &mut App) {} }
/// #
/// #   pub fn internal_plugin(_: &mut App) {}
/// # }
/// #
/// plugin_group! {
///     /// Doc comments and annotations are supported: they will be added to the generated plugin
///     /// group.
///     #[derive(Debug)]
///     pub struct PhysicsPlugins {
///         // If referencing a plugin within the same module, you must prefix it with a colon `:`.
///         :TickratePlugin,
///         // If referencing a plugin within a different module, there must be three colons `:::`
///         // between the final module and the plugin name.
///         collision::capsule:::CapsuleCollisionPlugin,
///         velocity:::VelocityPlugin,
///         // If you feature-flag a plugin, it will be automatically documented. There can only be
///         // one automatically documented feature flag, and it must be first. All other
///         // `#[cfg()]` attributes must be wrapped by `#[custom()]`.
///         #[cfg(feature = "external_forces")]
///         features:::ForcePlugin,
///         // More complicated `#[cfg()]`s and annotations are not supported by automatic doc
///         // generation, in which case you must wrap it in `#[custom()]`.
///         #[custom(cfg(target_family = "wasm"))]
///         web:::WebCompatibilityPlugin,
///         // You can nest `PluginGroup`s within other `PluginGroup`s, you just need the
///         // `#[plugin_group]` attribute. Its plugins are added at this position in the group.
///         #[plugin_group]
///         audio:::AudioPlugins,
///         // You can hide plugins from documentation.
///         #[doc(hidden)]
///         internal:::InternalPlugin,
///         // Plugins, nested groups and hidden plugins can be listed in any order. They are
///         // added to the group, and documented, in the order they are listed.
///         :LatePlugin,
///         // Can end with a "fn block" for plugin function members of the group. These are
///         // always added after the other members.
///         @fn {
///             :bullet_time_plugin,
///             #[cfg(feature = "external_forces")]
///             features:::force_debug_plugin,
///             #[doc(hidden)]
///             internal:::internal_plugin,
///         }
///     }
///     /// You may add doc comments after the plugin group as well. They will be appended after
///     /// the documented list of plugins.
/// }
/// ```
///
/// The attributes on each entry must come in this order: an optional `#[plugin_group]` or
/// `#[doc(hidden)]`, then an optional `#[cfg(feature = "...")]`, then any number of
/// `#[custom(...)]`.
#[macro_export]
macro_rules! plugin_group {
    {
        $(#[$group_meta:meta])*
        $vis:vis struct $group:ident {
            $(
                $(# $plugin_attr:tt)*
                $($plugin_path:ident::)* : $plugin_name:ident
                $(,)?
            )*
            $(
                @fn {
                    $(
                        $(# $fn_plugin_attr:tt)*
                        $($fn_plugin_path:ident::)* : $fn_plugin_name:ident
                        $(,)?
                    )*
                }
                $(,)?
            )?
        }
        $($(#[doc = $post_doc:literal])+)?
    } => {
        $(#[$group_meta])*
        ///
        #[doc = ::core::concat!(
            $(
                $crate::__plugin_group_doc!(
                    [$(# $plugin_attr)*] $($plugin_path::)* : $plugin_name
                ),
            )*
            $($(
                $crate::__plugin_group_doc!(
                    @fn [$(# $fn_plugin_attr)*] $($fn_plugin_path::)* : $fn_plugin_name
                ),
            )*)?
        )]
        $(
            ///
            $(#[doc = $post_doc])+
        )?
        $vis struct $group;

        impl $crate::PluginGroup for $group {
            fn build(self) -> $crate::PluginGroupBuilder {
                let mut group = $crate::PluginGroupBuilder::start::<Self>();

                $(
                    $crate::__plugin_group_add!(
                        group; [$(# $plugin_attr)*] $($plugin_path::)* : $plugin_name
                    );
                )*
                $($(
                    $crate::__plugin_group_add!(
                        @fn group; [$(# $fn_plugin_attr)*] $($fn_plugin_path::)* : $fn_plugin_name
                    );
                )*)?

                group
            }
        }
    };
}

/// Implementation detail of [`plugin_group!`]: adds a single entry to the group being built.
///
/// `$group` is passed in (rather than named here) so that it refers to the
/// `PluginGroupBuilder` variable declared by [`plugin_group!`] despite macro hygiene.
///
/// Attributes in an unsupported order are rejected:
///
/// ```compile_fail
/// # use bevy_app::*;
/// # #[derive(Default)]
/// # struct MyPlugins;
/// # impl PluginGroup for MyPlugins {
/// #     fn build(self) -> PluginGroupBuilder { PluginGroupBuilder::start::<Self>() }
/// # }
/// plugin_group! {
///     struct Outer {
///         #[cfg(feature = "foo")]
///         #[plugin_group]
///         :MyPlugins,
///     }
/// }
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __plugin_group_add {
    // A nested plugin group.
    (
        $group:ident;
        [
            #[plugin_group]
            $(#[cfg(feature = $feature:literal)])?
            $(#[custom($meta:meta)])*
        ]
        $($path:ident::)* : $name:ident
    ) => {
        $(#[cfg(feature = $feature)])?
        $(#[$meta])*
        {
            const _: () = {
                const fn check_default<T: ::core::default::Default>() {}
                check_default::<$($path::)*$name>();
            };

            $group = $group.add_group(<$($path::)*$name>::default());
        }
    };
    // A plugin, hidden from the documentation.
    (
        $group:ident;
        [
            #[doc(hidden)]
            $(#[cfg(feature = $feature:literal)])?
            $(#[custom($meta:meta)])*
        ]
        $($path:ident::)* : $name:ident
    ) => {
        $crate::__plugin_group_add!(
            $group; [$(#[cfg(feature = $feature)])? $(#[custom($meta)])*] $($path::)* : $name
        )
    };
    // A plugin.
    (
        $group:ident;
        [
            $(#[cfg(feature = $feature:literal)])?
            $(#[custom($meta:meta)])*
        ]
        $($path:ident::)* : $name:ident
    ) => {
        $(#[cfg(feature = $feature)])?
        $(#[$meta])*
        {
            const _: () = {
                const fn check_default<T: ::core::default::Default>() {}
                check_default::<$($path::)*$name>();
            };

            $group = $group.add(<$($path::)*$name>::default());
        }
    };
    // A function plugin, optionally hidden from the documentation.
    (
        @fn $group:ident;
        [
            $(#[doc(hidden)])?
            $(#[cfg(feature = $feature:literal)])?
            $(#[custom($meta:meta)])*
        ]
        $($path:ident::)* : $name:ident
    ) => {
        $(#[cfg(feature = $feature)])?
        $(#[$meta])*
        {
            $group = $group.add($($path::)*$name);
        }
    };
    (@fn $group:ident; [$($attr:tt)*] $($path:ident::)* : $name:ident) => {
        ::core::compile_error!(::core::concat!(
            "invalid attributes on `plugin_group!` function plugin `",
            ::core::stringify!($name),
            "`: expected an optional `#[doc(hidden)]`, then an optional ",
            "`#[cfg(feature = \"...\")]`, then any number of `#[custom(...)]`",
        ))
    };
    ($group:ident; [$($attr:tt)*] $($path:ident::)* : $name:ident) => {
        ::core::compile_error!(::core::concat!(
            "invalid attributes on `plugin_group!` entry `",
            ::core::stringify!($name),
            "`: expected an optional `#[plugin_group]` or `#[doc(hidden)]`, then an optional ",
            "`#[cfg(feature = \"...\")]`, then any number of `#[custom(...)]`",
        ))
    };
}

/// Implementation detail of [`plugin_group!`]: expands to the documentation line of a single
/// entry, or to an empty string if the entry is hidden.
#[doc(hidden)]
#[macro_export]
macro_rules! __plugin_group_doc {
    ([#[doc(hidden)] $($attr:tt)*] $($rest:tt)*) => { "" };
    (@fn [#[doc(hidden)] $($attr:tt)*] $($rest:tt)*) => { "" };
    (
        $(@fn)?
        [
            $(#[plugin_group])?
            $(#[cfg(feature = $feature:literal)])?
            $(#[custom($meta:meta)])*
        ]
        $($path:ident::)* : $name:ident
    ) => {
        ::core::concat!(
            " - [`", ::core::stringify!($name), "`](" $(, ::core::stringify!($path), "::")*, ::core::stringify!($name), ")"
            $(, " - with feature `", $feature, "`")?,
            "\n",
        )
    };
    // Invalid attributes are reported by `__plugin_group_add!`.
    ($($rest:tt)*) => { "" };
}

/// Combines multiple [`Plugin`]s into a single unit.
///
/// If you want an easier, but slightly more restrictive, method of implementing this trait, you
/// may be interested in the [`plugin_group!`] macro.
pub trait PluginGroup: Sized {
    /// Configures the [`Plugin`]s that are to be added.
    fn build(self) -> PluginGroupBuilder;
    /// Configures a name for the [`PluginGroup`] which is primarily used for debugging.
    fn name() -> String {
        core::any::type_name::<Self>().to_string()
    }
    /// Sets the value of the given [`Plugin`], if it exists
    fn set<T: Plugin>(self, plugin: T) -> PluginGroupBuilder {
        self.build().set(plugin)
    }
}

struct PluginEntry {
    plugin: Box<dyn Plugin>,
    enabled: bool,
}

impl PluginGroup for PluginGroupBuilder {
    fn build(self) -> PluginGroupBuilder {
        self
    }
}

/// Facilitates the creation and configuration of a [`PluginGroup`].
///
/// Provides a build ordering to ensure that [`Plugin`]s which produce/require a [`Resource`](bevy_ecs::resource::Resource)
/// are built before/after dependent/depending [`Plugin`]s. [`Plugin`]s inside the group
/// can be disabled, enabled or reordered.
pub struct PluginGroupBuilder {
    group_name: String,
    plugins: TypeIdHashMap<PluginEntry>,
    order: Vec<TypeId>,
}

impl PluginGroupBuilder {
    /// Start a new builder for the [`PluginGroup`].
    pub fn start<PG: PluginGroup>() -> Self {
        Self {
            group_name: PG::name(),
            plugins: Default::default(),
            order: Default::default(),
        }
    }

    /// Checks if the [`PluginGroupBuilder`] contains the given [`Plugin`].
    pub fn contains<T: Plugin>(&self) -> bool {
        self.plugins.contains_key(&TypeId::of::<T>())
    }

    /// Returns `true` if the [`PluginGroupBuilder`] contains the given [`Plugin`] and it's enabled.
    pub fn enabled<T: Plugin>(&self) -> bool {
        self.plugins
            .get(&TypeId::of::<T>())
            .is_some_and(|e| e.enabled)
    }

    /// Finds the index of a target [`Plugin`].
    fn index_of<Target: Plugin>(&self) -> Option<usize> {
        self.order
            .iter()
            .position(|&ty| ty == TypeId::of::<Target>())
    }

    // Insert the new plugin as enabled, and removes its previous ordering if it was
    // already present
    fn upsert_plugin_state<T: Plugin>(&mut self, plugin: T, added_at_index: usize) {
        self.upsert_plugin_entry_state(
            TypeId::of::<T>(),
            PluginEntry {
                plugin: Box::new(plugin),
                enabled: true,
            },
            added_at_index,
        );
    }

    // Insert the new plugin entry as enabled, and removes its previous ordering if it was
    // already present
    fn upsert_plugin_entry_state(
        &mut self,
        key: TypeId,
        plugin: PluginEntry,
        added_at_index: usize,
    ) {
        if let Some(entry) = self.plugins.insert(key, plugin) {
            if entry.enabled {
                warn!(
                    "You are replacing plugin '{}' that was not disabled.",
                    entry.plugin.name()
                );
            }
            if let Some(to_remove) = self
                .order
                .iter()
                .enumerate()
                .find(|(i, ty)| *i != added_at_index && **ty == key)
                .map(|(i, _)| i)
            {
                self.order.remove(to_remove);
            }
        }
    }

    /// Sets the value of the given [`Plugin`], if it exists.
    ///
    /// # Panics
    ///
    /// Panics if the [`Plugin`] does not exist.
    pub fn set<T: Plugin>(self, plugin: T) -> Self {
        self.try_set(plugin).unwrap_or_else(|_| {
            panic!(
                "{} does not exist in this PluginGroup",
                core::any::type_name::<T>(),
            )
        })
    }

    /// Tries to set the value of the given [`Plugin`], if it exists.
    ///
    /// If the given plugin doesn't exist returns self and the passed in [`Plugin`].
    pub fn try_set<T: Plugin>(mut self, plugin: T) -> Result<Self, (Self, T)> {
        match self.plugins.entry(TypeId::of::<T>()) {
            Entry::Occupied(mut entry) => {
                entry.get_mut().plugin = Box::new(plugin);

                Ok(self)
            }
            Entry::Vacant(_) => Err((self, plugin)),
        }
    }

    /// Adds the plugin [`Plugin`] at the end of this [`PluginGroupBuilder`]. If the plugin was
    /// already in the group, it is removed from its previous place.
    // This is not confusing, clippy!
    #[expect(
        clippy::should_implement_trait,
        reason = "This does not emulate the `+` operator, but is more akin to pushing to a stack."
    )]
    pub fn add<T: Plugin>(mut self, plugin: T) -> Self {
        let target_index = self.order.len();
        self.order.push(TypeId::of::<T>());
        self.upsert_plugin_state(plugin, target_index);
        self
    }

    /// Attempts to add the plugin [`Plugin`] at the end of this [`PluginGroupBuilder`].
    ///
    /// If the plugin was already in the group the addition fails.
    pub fn try_add<T: Plugin>(self, plugin: T) -> Result<Self, (Self, T)> {
        if self.contains::<T>() {
            return Err((self, plugin));
        }

        Ok(self.add(plugin))
    }

    /// Adds a [`PluginGroup`] at the end of this [`PluginGroupBuilder`]. If the plugin was
    /// already in the group, it is removed from its previous place.
    pub fn add_group(mut self, group: impl PluginGroup) -> Self {
        let Self {
            mut plugins, order, ..
        } = group.build();

        for plugin_id in order {
            self.upsert_plugin_entry_state(
                plugin_id,
                plugins.remove(&plugin_id).unwrap(),
                self.order.len(),
            );

            self.order.push(plugin_id);
        }

        self
    }

    /// Adds a [`Plugin`] in this [`PluginGroupBuilder`] before the plugin of type `Target`.
    ///
    /// If the plugin was already the group, it is removed from its previous place.
    ///
    /// # Panics
    ///
    /// Panics if `Target` is not already in this [`PluginGroupBuilder`].
    pub fn add_before<Target: Plugin>(self, plugin: impl Plugin) -> Self {
        self.try_add_before_overwrite::<Target, _>(plugin)
            .unwrap_or_else(|_| {
                panic!(
                    "Plugin does not exist in group: {}.",
                    core::any::type_name::<Target>()
                )
            })
    }

    /// Adds a [`Plugin`] in this [`PluginGroupBuilder`] before the plugin of type `Target`.
    ///
    /// If the plugin was already in the group the add fails. If there isn't a plugin
    /// of type `Target` in the group the plugin we're trying to insert is returned.
    pub fn try_add_before<Target: Plugin, Insert: Plugin>(
        self,
        plugin: Insert,
    ) -> Result<Self, (Self, Insert)> {
        if self.contains::<Insert>() {
            return Err((self, plugin));
        }

        self.try_add_before_overwrite::<Target, _>(plugin)
    }

    /// Adds a [`Plugin`] in this [`PluginGroupBuilder`] before the plugin of type `Target`.
    ///
    /// If the plugin was already in the group, it is removed from its previous places.
    /// If there isn't a plugin of type `Target` in the group the plugin we're trying to insert
    /// is returned.
    pub fn try_add_before_overwrite<Target: Plugin, Insert: Plugin>(
        mut self,
        plugin: Insert,
    ) -> Result<Self, (Self, Insert)> {
        let Some(target_index) = self.index_of::<Target>() else {
            return Err((self, plugin));
        };

        self.order.insert(target_index, TypeId::of::<Insert>());
        self.upsert_plugin_state(plugin, target_index);
        Ok(self)
    }

    /// Adds a [`Plugin`] in this [`PluginGroupBuilder`] after the plugin of type `Target`.
    ///
    /// If the plugin was already the group, it is removed from its previous place.
    ///
    /// # Panics
    ///
    /// Panics if `Target` is not already in this [`PluginGroupBuilder`].
    pub fn add_after<Target: Plugin>(self, plugin: impl Plugin) -> Self {
        self.try_add_after_overwrite::<Target, _>(plugin)
            .unwrap_or_else(|_| {
                panic!(
                    "Plugin does not exist in group: {}.",
                    core::any::type_name::<Target>()
                )
            })
    }

    /// Adds a [`Plugin`] in this [`PluginGroupBuilder`] after the plugin of type `Target`.
    ///
    /// If the plugin was already in the group the add fails. If there isn't a plugin
    /// of type `Target` in the group the plugin we're trying to insert is returned.
    pub fn try_add_after<Target: Plugin, Insert: Plugin>(
        self,
        plugin: Insert,
    ) -> Result<Self, (Self, Insert)> {
        if self.contains::<Insert>() {
            return Err((self, plugin));
        }

        self.try_add_after_overwrite::<Target, _>(plugin)
    }

    /// Adds a [`Plugin`] in this [`PluginGroupBuilder`] after the plugin of type `Target`.
    ///
    /// If the plugin was already in the group, it is removed from its previous places.
    /// If there isn't a plugin of type `Target` in the group the plugin we're trying to insert
    /// is returned.
    pub fn try_add_after_overwrite<Target: Plugin, Insert: Plugin>(
        mut self,
        plugin: Insert,
    ) -> Result<Self, (Self, Insert)> {
        let Some(target_index) = self.index_of::<Target>() else {
            return Err((self, plugin));
        };

        let target_index = target_index + 1;

        self.order.insert(target_index, TypeId::of::<Insert>());
        self.upsert_plugin_state(plugin, target_index);
        Ok(self)
    }

    /// Enables a [`Plugin`].
    ///
    /// [`Plugin`]s within a [`PluginGroup`] are enabled by default. This function is used to
    /// opt back in to a [`Plugin`] after [disabling](Self::disable) it. If there are no plugins
    /// of type `T` in this group, it will panic.
    pub fn enable<T: Plugin>(mut self) -> Self {
        let plugin_entry = self
            .plugins
            .get_mut(&TypeId::of::<T>())
            .expect("Cannot enable a plugin that does not exist.");
        plugin_entry.enabled = true;
        self
    }

    /// Disables a [`Plugin`], preventing it from being added to the [`App`] with the rest of the
    /// [`PluginGroup`]. The disabled [`Plugin`] keeps its place in the [`PluginGroup`], so it can
    /// still be used for ordering with [`add_before`](Self::add_before) or
    /// [`add_after`](Self::add_after), or it can be [re-enabled](Self::enable). If there are no
    /// plugins of type `T` in this group, it will panic.
    pub fn disable<T: Plugin>(mut self) -> Self {
        let plugin_entry = self
            .plugins
            .get_mut(&TypeId::of::<T>())
            .expect("Cannot disable a plugin that does not exist.");
        plugin_entry.enabled = false;
        self
    }

    /// Consumes the [`PluginGroupBuilder`] and [builds](Plugin::build) the contained [`Plugin`]s
    /// in the order specified.
    ///
    /// # Panics
    ///
    /// Panics if one of the plugin in the group was already added to the application.
    #[track_caller]
    pub fn finish(mut self, app: &mut App) {
        for ty in &self.order {
            if let Some(entry) = self.plugins.remove(ty)
                && entry.enabled
            {
                debug!("added plugin: {}", entry.plugin.name());
                if let Err(AppError::DuplicatePlugin { plugin_name }) =
                    app.add_boxed_plugin(entry.plugin)
                {
                    panic!(
                        "Error adding plugin {} in group {}: plugin was already added in application",
                        plugin_name,
                        self.group_name
                    );
                }
            }
        }
    }
}

/// A plugin group which doesn't do anything. Useful for examples:
/// ```
/// # use bevy_app::prelude::*;
/// use bevy_app::NoopPluginGroup as MinimalPlugins;
///
/// fn main(){
///     App::new().add_plugins(MinimalPlugins).run();
/// }
/// ```
#[doc(hidden)]
pub struct NoopPluginGroup;

impl PluginGroup for NoopPluginGroup {
    fn build(self) -> PluginGroupBuilder {
        PluginGroupBuilder::start::<Self>()
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use core::{any::TypeId, fmt::Debug};

    use super::PluginGroupBuilder;
    use crate::{App, NoopPluginGroup, Plugin, PluginGroup};

    #[derive(Default)]
    struct PluginA;
    impl Plugin for PluginA {
        fn build(&self, _: &mut App) {}
    }

    #[derive(Default)]
    struct PluginB;
    impl Plugin for PluginB {
        fn build(&self, _: &mut App) {}
    }

    #[derive(Default)]
    struct PluginC;
    impl Plugin for PluginC {
        fn build(&self, _: &mut App) {}
    }

    fn plugin_d(_: &mut App) {}
    fn plugin_e(_: &mut App) {}

    #[derive(PartialEq, Debug)]
    struct PluginWithData(u32);
    impl Plugin for PluginWithData {
        fn build(&self, _: &mut App) {}
    }

    fn get_plugin<T: Debug + 'static>(group: &PluginGroupBuilder, id: TypeId) -> &T {
        (&*group.plugins[&id].plugin as &dyn core::any::Any)
            .downcast_ref::<T>()
            .unwrap()
    }

    #[test]
    fn contains() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB);

        assert!(group.contains::<PluginA>());
        assert!(!group.contains::<PluginC>());

        let group = group.disable::<PluginA>();

        assert!(group.enabled::<PluginB>());
        assert!(!group.enabled::<PluginA>());
    }

    #[test]
    fn basic_ordering() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB)
            .add(PluginC);

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginB>(),
                TypeId::of::<PluginC>(),
            ]
        );
    }

    #[test]
    fn add_before() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB)
            .add_before::<PluginB>(PluginC);

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
                TypeId::of::<PluginB>(),
            ]
        );
    }

    #[test]
    fn try_add_before() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>().add(PluginA);

        let Ok(group) = group.try_add_before::<PluginA, _>(PluginC) else {
            panic!("PluginA wasn't in group");
        };

        assert_eq!(
            group.order,
            vec![TypeId::of::<PluginC>(), TypeId::of::<PluginA>(),]
        );

        assert!(group.try_add_before::<PluginA, _>(PluginC).is_err());
    }

    #[test]
    #[should_panic(
        expected = "Plugin does not exist in group: bevy_app::plugin_group::tests::PluginB."
    )]
    fn add_before_nonexistent() {
        PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add_before::<PluginB>(PluginC);
    }

    #[test]
    fn add_after() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB)
            .add_after::<PluginA>(PluginC);

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
                TypeId::of::<PluginB>(),
            ]
        );
    }

    #[test]
    fn try_add_after() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB);

        let Ok(group) = group.try_add_after::<PluginA, _>(PluginC) else {
            panic!("PluginA wasn't in group");
        };

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
                TypeId::of::<PluginB>(),
            ]
        );

        assert!(group.try_add_after::<PluginA, _>(PluginC).is_err());
    }

    #[test]
    #[should_panic(
        expected = "Plugin does not exist in group: bevy_app::plugin_group::tests::PluginB."
    )]
    fn add_after_nonexistent() {
        PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add_after::<PluginB>(PluginC);
    }

    #[test]
    fn add_overwrite() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginWithData(0x0F))
            .add(PluginC);

        let id = TypeId::of::<PluginWithData>();
        assert_eq!(
            get_plugin::<PluginWithData>(&group, id),
            &PluginWithData(0x0F)
        );

        let group = group.add(PluginWithData(0xA0));

        assert_eq!(
            get_plugin::<PluginWithData>(&group, id),
            &PluginWithData(0xA0)
        );
        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
                TypeId::of::<PluginWithData>(),
            ]
        );

        let Ok(group) = group.try_add_before_overwrite::<PluginA, _>(PluginWithData(0x01)) else {
            panic!("PluginA wasn't in group");
        };
        assert_eq!(
            get_plugin::<PluginWithData>(&group, id),
            &PluginWithData(0x01)
        );
        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginWithData>(),
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
            ]
        );

        let Ok(group) = group.try_add_after_overwrite::<PluginA, _>(PluginWithData(0xdeadbeef))
        else {
            panic!("PluginA wasn't in group");
        };
        assert_eq!(
            get_plugin::<PluginWithData>(&group, id),
            &PluginWithData(0xdeadbeef)
        );
        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginWithData>(),
                TypeId::of::<PluginC>(),
            ]
        );
    }

    #[test]
    fn readd() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB)
            .add(PluginC)
            .add(PluginB);

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
                TypeId::of::<PluginB>(),
            ]
        );
    }

    #[test]
    fn readd_before() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB)
            .add(PluginC)
            .add_before::<PluginB>(PluginC);

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
                TypeId::of::<PluginB>(),
            ]
        );
    }

    #[test]
    fn readd_after() {
        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB)
            .add(PluginC)
            .add_after::<PluginA>(PluginC);

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginC>(),
                TypeId::of::<PluginB>(),
            ]
        );
    }

    #[test]
    fn add_basic_subgroup() {
        let group_a = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginB);

        let group_b = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add_group(group_a)
            .add(PluginC);

        assert_eq!(
            group_b.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginB>(),
                TypeId::of::<PluginC>(),
            ]
        );
    }

    #[test]
    fn add_conflicting_subgroup() {
        let group_a = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginA)
            .add(PluginC);

        let group_b = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add(PluginB)
            .add(PluginC);

        let group = PluginGroupBuilder::start::<NoopPluginGroup>()
            .add_group(group_a)
            .add_group(group_b);

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginB>(),
                TypeId::of::<PluginC>(),
            ]
        );
    }

    plugin_group! {
        #[derive(Default)]
        struct PluginGroupA {
            :PluginA
        }
    }
    plugin_group! {
        #[derive(Default)]
        struct PluginGroupB {
            :PluginB
        }
    }
    plugin_group! {
        struct PluginGroupC {
            :PluginC
            #[plugin_group]
            :PluginGroupA,
            #[plugin_group]
            :PluginGroupB,
        }
    }
    #[test]
    fn construct_nested_plugin_groups() {
        PluginGroupC {}.build();
    }
    plugin_group! {
        #[derive(Default)]
        struct PluginGroupD {
            :PluginA
            @fn {
                #[doc(hidden)]
                :plugin_d
            }
        }
    }
    plugin_group! {
        #[derive(Default)]
        struct PluginGroupE {
            @fn {
                :plugin_e
            }
        }
    }
    plugin_group! {
        struct PluginGroupF {
            :PluginB
            #[plugin_group]
            :PluginGroupD,
            #[plugin_group]
            :PluginGroupE,
        }
    }
    #[test]
    fn construct_nested_plugin_groups_with_plugin_functions() {
        fn type_id_of<T: Plugin>(_: T) -> TypeId {
            TypeId::of::<T>()
        }

        let group = PluginGroupF {}.build();

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginB>(),
                TypeId::of::<PluginA>(),
                type_id_of(plugin_d),
                type_id_of(plugin_e),
            ]
        );
    }

    plugin_group! {
        struct InterleavedGroup {
            :PluginA,
            #[plugin_group]
            :PluginGroupB,
            #[doc(hidden)]
            :PluginWithDefault,
            :PluginC,
            #[custom(cfg(any()))]
            :PluginDisabledByCfg,
            #[plugin_group]
            :PluginGroupE,
            @fn {
                #[doc(hidden)]
                :plugin_d,
            }
        }
    }

    #[derive(Default)]
    struct PluginWithDefault;
    impl Plugin for PluginWithDefault {
        fn build(&self, _: &mut App) {}
    }

    #[derive(Default)]
    #[expect(
        dead_code,
        reason = "Its `plugin_group!` entry is always disabled by `cfg`."
    )]
    struct PluginDisabledByCfg;
    impl Plugin for PluginDisabledByCfg {
        fn build(&self, _: &mut App) {}
    }

    #[test]
    fn interleaved_plugin_groups_keep_declared_order() {
        fn type_id_of<T: Plugin>(_: T) -> TypeId {
            TypeId::of::<T>()
        }

        let group = InterleavedGroup.build();

        assert_eq!(
            group.order,
            vec![
                TypeId::of::<PluginA>(),
                TypeId::of::<PluginB>(),
                TypeId::of::<PluginWithDefault>(),
                TypeId::of::<PluginC>(),
                type_id_of(plugin_e),
                type_id_of(plugin_d),
            ]
        );
    }

    #[test]
    fn plugin_group_doc_lines() {
        assert_eq!(
            crate::__plugin_group_doc!([] :PluginA),
            " - [`PluginA`](PluginA)\n"
        );
        assert_eq!(
            crate::__plugin_group_doc!([#[plugin_group] #[cfg(feature = "foo")]] a::b:::Group),
            " - [`Group`](a::b::Group) - with feature `foo`\n"
        );
        assert_eq!(
            crate::__plugin_group_doc!([#[custom(cfg(any()))]] :PluginA),
            " - [`PluginA`](PluginA)\n"
        );
        assert_eq!(
            crate::__plugin_group_doc!(@fn [#[cfg(feature = "foo")]] :plugin_d),
            " - [`plugin_d`](plugin_d) - with feature `foo`\n"
        );
        assert_eq!(crate::__plugin_group_doc!([#[doc(hidden)]] :PluginA), "");
        assert_eq!(
            crate::__plugin_group_doc!(@fn [#[doc(hidden)]] :plugin_d),
            ""
        );
    }
}
