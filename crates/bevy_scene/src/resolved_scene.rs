use crate::{Ready, ResolveContext, ResolveSceneError, Scene, SceneList, ScenePatch};
use bevy_asset::{AssetId, AssetPath, AssetServer, Assets, Handle, UntypedAssetId};
use bevy_ecs::{
    bundle::{Bundle, BundleScratch, BundleWriter},
    component::{Component, ComponentsRegistrator},
    entity::Entity,
    error::{BevyError, Result},
    relationship::{Relationship, RelationshipTarget},
    template::{
        FromTemplate, SceneEntityReference, SceneEntityReferences, Template, TemplateContext,
    },
    world::{EntityWorldMut, World, WorldId},
};
use bevy_platform::collections::HashSet;
use bevy_utils::{TypeIdHashMap, TypeIdIndexMap};
use core::any::{Any, TypeId};
use thiserror::Error;

/// A final "spawnable" root [`ResolvedScene`].
pub struct ResolvedSceneRoot {
    /// The root [`ResolvedScene`].
    pub scene: ResolvedScene,
}

impl ResolvedSceneRoot {
    /// Resolves the current `scene` (using [`Scene::resolve`]). This should only be called after every dependency has loaded from the `scene`'s
    /// [`Scene::register_dependencies`].
    pub fn resolve(
        scene: Box<dyn Scene>,
        assets: &AssetServer,
        patches: &Assets<ScenePatch>,
    ) -> Result<Self, ResolveSceneError> {
        let mut resolved_scene = ResolvedScene::default();
        scene.resolve_box(
            &mut ResolveContext {
                assets,
                patches,
                cached: None,
            },
            &mut resolved_scene,
        )?;
        Ok(ResolvedSceneRoot {
            scene: resolved_scene,
        })
    }

    /// This will spawn a new [`Entity`], then call [`ResolvedSceneRoot::apply`] on it.
    /// If this fails mid-spawn, the intermediate entity will be despawned.
    pub fn spawn<'w>(&self, world: &'w mut World) -> Result<EntityWorldMut<'w>, ApplySceneError> {
        let mut entity = world.spawn_empty();
        let result = self.apply(&mut entity, &mut BundleScratch::default());
        match result {
            Ok(_) => Ok(entity),
            Err(err) => {
                entity.despawn();
                Err(err)
            }
        }
    }

    /// Applies this scene to the given [`EntityWorldMut`].
    ///
    /// This will apply all of the [`Template`]s in this root [`ResolvedScene`] to the entity. It will also
    /// spawn all of this [`ResolvedScene`]'s related entities.
    ///
    /// If this root [`ResolvedScene`] includes a cached scene, that scene will be applied _first_.
    pub fn apply(
        &self,
        entity: &mut EntityWorldMut,
        bundle_scratch: &mut BundleScratch,
    ) -> Result<(), ApplySceneError> {
        let mut entity_references = SceneEntityReferences::default();
        let mut context = TemplateContext::new(entity, &mut entity_references);

        let result = self.scene.apply(&mut context, bundle_scratch);
        if !bundle_scratch.is_empty() {
            // SAFETY: Components comes from the same world as the `context` passed in to self.scene.apply above
            unsafe {
                bundle_scratch.manual_drop(entity.world().components());
            }
        }
        result
    }
}

/// A final "spawnable" root list of [`ResolvedScene`]s.
pub struct ResolvedSceneListRoot {
    /// The root [`ResolvedScene`] list.
    pub scenes: Vec<ResolvedScene>,
}

impl ResolvedSceneListRoot {
    /// Resolves the current `scene_list` (using [`SceneList::resolve_list`]). This should only be
    /// called after every dependency has loaded from the `scene_list`'s [`SceneList::register_dependencies`].
    pub fn resolve(
        scene_list: Box<dyn SceneList>,
        assets: &AssetServer,
        patches: &Assets<ScenePatch>,
    ) -> Result<Self, ResolveSceneError> {
        let mut resolved_scenes = Vec::new();
        scene_list.resolve_list_box(
            &mut ResolveContext {
                assets,
                patches,
                cached: None,
            },
            &mut resolved_scenes,
        )?;
        Ok(ResolvedSceneListRoot {
            scenes: resolved_scenes,
        })
    }
    /// Spawns a new [`Entity`] for each [`ResolvedScene`] in the list, and applies that [`ResolvedScene`] to them.
    pub fn spawn<'w>(&self, world: &'w mut World) -> Result<Vec<Entity>, ApplySceneError> {
        self.spawn_with(world, |_| {})
    }

    pub(crate) fn spawn_with(
        &self,
        world: &mut World,
        func: impl Fn(&mut EntityWorldMut),
    ) -> Result<Vec<Entity>, ApplySceneError> {
        let mut entities = Vec::new();
        let mut entity_references = SceneEntityReferences::default();
        let mut bundle_scratch = BundleScratch::default();
        for scene in self.scenes.iter() {
            let mut entity = if let Some(entity_index) = scene.entity_references.first().copied() {
                let entity = entity_references.get(entity_index, world);
                world.entity_mut(entity)
            } else {
                world.spawn_empty()
            };

            func(&mut entity);
            entities.push(entity.id());
            let result = scene.apply(
                &mut TemplateContext::new(&mut entity, &mut entity_references),
                &mut bundle_scratch,
            );
            if let Err(err) = result {
                // SAFETY: Components comes from the same world as the `context` passed in to self.scene.apply above
                unsafe {
                    bundle_scratch.manual_drop(entity.world().components());
                }
                return Err(err);
            }
        }

        Ok(entities)
    }
}

/// A final resolved scene (usually produced by calling [`Scene::resolve`]). This consists of:
/// 1. A collection of [`Template`]s to apply to a spawned [`Entity`], which are stored as [`ErasedTemplate`]s and [`ErasedBundleTemplate`]s.
/// 2. A collection of [`RelatedResolvedScenes`], which will be spawned as "related" entities (ex: [`Children`] entities).
/// 3. An optional cached [`ScenePatch`].
///
/// This uses "copy-on-write" behavior for cached scenes. If a [`Template`] is requested which the cached scene has as well,
/// it will be cloned (using [`Template::clone_template`]) and added to the current [`ResolvedScene`].
///
/// When applying this [`ResolvedScene`] to an [`Entity`], the cached scene (including its related scenes) is applied _first_. _Then_ this
/// [`ResolvedScene`] is applied.
///
/// [`Scene::resolve`]: crate::Scene::resolve
/// [`Children`]: bevy_ecs::hierarchy::Children
#[derive(Default)]
pub struct ResolvedScene {
    /// The collection of component [`Template`]s to apply to a spawned [`Entity`]. This can have multiple copies of the same [`Template`].
    component_templates: Vec<Box<dyn ErasedTemplate>>,
    /// The collection of Bundle templates to apply to a spawned [`Entity`].
    bundle_templates: Vec<Box<dyn ErasedBundleTemplate>>,
    /// The collection of [`RelatedResolvedScenes`], which will be spawned as "related" entities (ex: [`Children`] entities).
    ///
    /// [`Children`]: bevy_ecs::hierarchy::Children
    // PERF: special casing Children might make sense here to avoid hashing
    pub(crate) related: TypeIdIndexMap<RelatedResolvedScenes>,
    /// The cached [`ScenePatch`] to apply _first_ before applying this [`ResolvedScene`].
    cached: Option<CachedSceneInfo>,
    /// A [`TypeId`] to `templates` index mapping. If a [`Template`] is intended to be shared / patched across scenes, it should be registered
    /// here.
    template_indices: TypeIdHashMap<usize>,
    /// A list of all [`SceneEntityReference`] values associated with this entity. There can be more than one if this scene uses
    /// "flattened" caching.
    pub entity_references: Vec<SceneEntityReference>,
}

impl core::fmt::Debug for ResolvedScene {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ResolvedScene")
            .field("cached", &self.cached)
            .field("template_types", &self.template_indices.keys())
            .field("related", &self.related)
            .field("entity_references", &self.entity_references)
            .finish()
    }
}

impl ResolvedScene {
    /// Applies this scene to the given [`TemplateContext`] (which holds an already-spawned [`EntityWorldMut`]).
    ///
    /// This will apply all of the [`Template`]s in this [`ResolvedScene`] to the entity in the [`TemplateContext`]. It will also
    /// spawn all of this [`ResolvedScene`]'s related entities.
    ///
    /// If this [`ResolvedScene`] includes a cached scene, that scene will be applied _first_.
    fn apply(
        &self,
        context: &mut TemplateContext,
        bundle_scratch: &mut BundleScratch,
    ) -> Result<(), ApplySceneError> {
        self.apply_with(context, bundle_scratch, |_, _| {})
    }

    /// Applies this scene to the given [`TemplateContext`] (which holds an already-spawned [`EntityWorldMut`]).
    ///
    /// This will apply all of the [`Template`]s in this [`ResolvedScene`] to the entity in the [`TemplateContext`]. It will also
    /// spawn all of this [`ResolvedScene`]'s related entities.
    ///
    /// If this [`ResolvedScene`] includes a cached scene, that scene will be applied _first_.
    ///
    /// This will call `writer_ops` right before calling [`BundleWriter::write`]. This will pass in the `context` value,
    /// which is the same context used to write all of the scene components to the [`BundleWriter`]. This ensures that
    /// writing to [`BundleWriter`] with the [`TemplateContext`] is safe (although those functions, if they are called, are still
    /// unsafe functions / the caller should verify they are using the passed in `context`).
    fn apply_with(
        &self,
        context: &mut TemplateContext,
        bundle_scratch: &mut BundleScratch,
        writer_ops: impl FnOnce(&mut TemplateContext, &mut BundleWriter),
    ) -> Result<(), ApplySceneError> {
        let mut bundle_writer = bundle_scratch.writer();
        for entity_reference in self.entity_references.iter().copied() {
            context
                .entity_references
                .set(entity_reference, context.entity.id());
        }
        if let Some(cached) = &self.cached {
            let scene_patches = context.resource::<Assets<ScenePatch>>();
            let Some(patch) = scene_patches.get(&cached.handle) else {
                return Err(ApplySceneError::MissingCachedScene {
                    path: cached.handle.path().cloned(),
                    id: cached.handle.id(),
                });
            };
            let Some(resolved_cached) = &patch.resolved else {
                return Err(ApplySceneError::UnresolvedCachedScene {
                    path: cached.handle.path().cloned(),
                    id: cached.handle.id(),
                });
            };
            let resolved_cached = resolved_cached.clone();
            // SAFETY: bundle_writer is used with the same World across all template.apply calls,
            // and the next bundle_writer.write call
            unsafe {
                resolved_cached
                    .scene
                    .apply_templates_without_bundle_write(
                        context,
                        &mut bundle_writer,
                        // this will skip building / inserting templates that
                        // have local copies in the current scene
                        // (cached templates are copy-on-write)()
                        &cached.duplicate_templates,
                    )
                    .map_err(|e| ApplySceneError::CachedSceneApplyError {
                        cached: cached.handle.path().cloned(),
                        error: Box::new(e),
                    })?;
                self.apply_templates_without_bundle_write(context, &mut bundle_writer, ())?;
                // SAFETY: World is only used for component registration, which does not affect
                // the entity location
                let components = &mut context.entity.world_mut().components_registrator();
                // This inserts empty RelationshipTarget collections to avoid archetype moves when then related entities are spawned
                // It pre-allocates space in the collection to avoid reallocs as related entities are added.
                for related in self.related.values() {
                    (related.insert_relationship_target)(
                        &mut bundle_writer,
                        components,
                        related.scenes.len(),
                    );
                }

                (writer_ops)(context, &mut bundle_writer);

                bundle_writer.write(context.entity);

                resolved_cached
                    .scene
                    .apply_related(context, bundle_scratch)?;
                self.apply_related(context, bundle_scratch)?;
            }
        } else {
            // SAFETY: bundle_writer was used with the same World across all cases in this function,
            unsafe {
                self.apply_templates_without_bundle_write(context, &mut bundle_writer, ())?;
                // SAFETY: World is only used for component registration, which does not affect
                // the entity location
                let components = &mut context.entity.world_mut().components_registrator();
                // This inserts empty RelationshipTarget collections to avoid archetype moves when then related entities are spawned
                // It pre-allocates space in the collection to avoid reallocs as related entities are added.
                for related in self.related.values() {
                    (related.insert_relationship_target)(
                        &mut bundle_writer,
                        components,
                        related.scenes.len(),
                    );
                }
                (writer_ops)(context, &mut bundle_writer);
                bundle_writer.write(context.entity);
                self.apply_related(context, bundle_scratch)?;
            }
        };

        let entity = context.entity.id();
        context.entity.world_scope(|world| {
            world.trigger(Ready { entity });
        });

        Ok(())
    }

    /// # Safety
    ///
    /// `bundle_writer` must either be empty or only contain components registered with the given
    /// `context`'s World.
    unsafe fn apply_templates_without_bundle_write(
        &self,
        context: &mut TemplateContext,
        bundle_writer: &mut BundleWriter,
        skip_templates: impl SkipTemplate,
    ) -> Result<(), ApplySceneError> {
        let world_id = context.entity.world().id();
        for template in &self.component_templates {
            if skip_templates.should_skip((**template).type_id()) {
                continue;
            }
            // SAFETY: bundle_writer is used with the same World across all template.apply calls,
            // and the next bundle_writer.write call. If a template replaces the World, the assertion below
            // panics before the components are written or dropped
            let result = unsafe { template.apply(context, bundle_writer) };
            assert_same_world(context, world_id);
            result.map_err(ApplySceneError::TemplateBuildError)?;
        }

        for template in &self.bundle_templates {
            let result = template.apply(context);
            assert_same_world(context, world_id);
            result.map_err(ApplySceneError::TemplateBuildError)?;
        }
        Ok(())
    }

    fn apply_related(
        &self,
        context: &mut TemplateContext,
        bundle_scratch: &mut BundleScratch,
    ) -> Result<(), ApplySceneError> {
        for related_resolved_scenes in self.related.values() {
            let target = context.entity.id();
            let TemplateContext {
                entity,
                entity_references,
            } = context;
            entity.world_scope(|world| -> Result<(), ApplySceneError> {
                for (index, scene) in related_resolved_scenes.scenes.iter().enumerate() {
                    let mut entity =
                        if let Some(entity_reference) = scene.entity_references.first().copied() {
                            let entity = entity_references.get(entity_reference, world);
                            world.entity_mut(entity)
                        } else {
                            world.spawn_empty()
                        };

                    scene
                        .apply_with(
                            &mut TemplateContext::new(&mut entity, entity_references),
                            bundle_scratch,
                            |context, bundle_writer| {
                                // SAFETY: `context` is used to write all previous `bundle_writer` components
                                // and is also used to write this relationship component
                                unsafe {
                                    (related_resolved_scenes.insert_relationship)(
                                        bundle_writer,
                                        // SAFETY: World is only used for component registration, which does not affect
                                        // the entity location
                                        &mut context.entity.world_mut().components_registrator(),
                                        target,
                                    );
                                }
                            },
                        )
                        .map_err(|e| ApplySceneError::RelatedSceneError {
                            relationship_type_name: related_resolved_scenes.relationship_name,
                            index,
                            error: Box::new(e),
                        })?;
                }
                Ok(())
            })?;
        }

        Ok(())
    }

    /// This will get the [`Template`], if it already exists in this [`ResolvedScene`]. If it doesn't exist,
    /// it will use [`Default`] to create a new [`Template`].
    ///
    /// This uses "copy-on-write" behavior for cached scenes. If a [`Template`] is requested which the cached scene has as well,
    /// it will be cloned (using [`Template::clone_template`]), added to the current [`ResolvedScene`], and returned.
    ///
    /// This will ignore [`Template`]s added to this scene using [`ResolvedScene::push_template`], as these are not registered as the "canonical"
    /// [`Template`] for a given [`TypeId`].
    pub fn get_or_insert_template<
        'a,
        T: Template<Output: SceneEffect> + Default + Send + Sync + 'static,
    >(
        &'a mut self,
        context: &mut ResolveContext,
    ) -> &'a mut T {
        (self.get_or_insert_erased_template(context, TypeId::of::<T>(), || Box::new(T::default()))
            as &mut dyn Any)
            // PERF: this could be unchecked, given that we control what is stored here
            // The method isn't stable yet, and it would require making get_or_insert_erased_template unsafe
            .downcast_mut()
            .unwrap()
    }

    /// Like [`Self::get_or_insert_template`], but it takes a [`FromTemplate`] type, which is used to look
    /// up the [`Template`] to add.
    pub fn get_or_insert_from_template<
        'a,
        T: FromTemplate<Template: Template<Output: SceneEffect> + Default + Send + Sync + 'static>,
    >(
        &'a mut self,
        context: &mut ResolveContext,
    ) -> &'a mut T::Template {
        self.get_or_insert_template::<T::Template>(context)
    }

    /// Inserts the given [`Template`]. This will overwrite the existing [`Template`] of that type if it already exists.
    pub fn insert_template<T: Template<Output: SceneEffect> + Send + Sync + 'static>(
        &mut self,
        template: T,
    ) {
        self.insert_erased_template(TypeId::of::<T>(), Box::new(template));
    }

    /// Inserts the given [`Template`] with the given `type_id`. This will overwrite the existing [`Template`] of that type if it already exists.
    pub fn insert_erased_template(&mut self, type_id: TypeId, template: Box<dyn ErasedTemplate>) {
        match self.template_indices.entry(type_id) {
            bevy_utils::TypeIdHashMapEntry::Occupied(occupied_entry) => {
                let index = *occupied_entry.get();
                // SAFETY: just looked up a valid index
                let stored_template = unsafe { self.component_templates.get_unchecked_mut(index) };
                *stored_template = template;
            }
            bevy_utils::TypeIdHashMapEntry::Vacant(vacant_entry) => {
                vacant_entry.insert(self.component_templates.len());
                self.component_templates.push(template);
            }
        }
    }

    /// This will get the [`ErasedTemplate`] for the given [`TypeId`], if it already exists in this [`ResolvedScene`]. If it doesn't exist,
    /// it will use the `default` function to create a new [`ErasedTemplate`]. _For correctness, the [`TypeId`] of the [`Template`] returned
    /// by `default` should match the passed in `type_id`_.
    ///
    /// This uses "copy-on-write" behavior for cached scenes. If a [`Template`] is requested which the cached scene has as well,
    /// it will be cloned (using [`Template::clone_template`]), added to the current [`ResolvedScene`], and returned.
    ///
    /// This will ignore [`Template`]s added to this scene using [`ResolvedScene::push_template`], as these are not registered as the "canonical"
    /// [`Template`] for a given [`TypeId`].
    pub fn get_or_insert_erased_template<'a>(
        &'a mut self,
        context: &mut ResolveContext,
        type_id: TypeId,
        default: fn() -> Box<dyn ErasedTemplate>,
    ) -> &'a mut dyn ErasedTemplate {
        let mut is_cached = false;
        let index = self.template_indices.entry(type_id).or_insert_with(|| {
            let index = self.component_templates.len();
            let value = if let Some(cached_patch) = &mut context.cached
                && let Some(resolved_cached) = &cached_patch.resolved
                && let Some(cached_template) =
                    resolved_cached.scene.get_direct_erased_template(type_id)
            {
                is_cached = true;
                cached_template.clone_template()
            } else {
                default()
            };
            self.component_templates.push(value);
            index
        });
        let template = self
            .component_templates
            .get_mut(*index)
            .map(|value| &mut **value)
            .unwrap();

        if is_cached {
            self.cached
                .as_mut()
                .unwrap()
                .duplicate_templates
                .insert(type_id);
        }

        template
    }

    /// Returns the [`ErasedTemplate`] for the given `type_id`, if it exists in this [`ResolvedScene`]. This ignores cached scenes.
    pub fn get_direct_erased_template(&self, type_id: TypeId) -> Option<&dyn ErasedTemplate> {
        let index = self.template_indices.get(&type_id)?;
        Some(&*self.component_templates[*index])
    }

    /// Adds the `template` to the "back" of the [`ResolvedScene`] (it will applied later than earlier [`Template`]s).
    pub fn push_template<T: Template<Output: SceneEffect> + Send + Sync + 'static>(
        &mut self,
        template: T,
    ) {
        self.push_template_erased(Box::new(template));
    }

    /// Adds the `template` to the "back" of the [`ResolvedScene`] (it will applied later than earlier [`Template`]s).
    pub fn push_template_erased(&mut self, template: Box<dyn ErasedTemplate>) {
        self.component_templates.push(template);
    }

    /// Adds the `template` to the "back" of the [`ResolvedScene`] (it will applied later than earlier [`Template`]s).
    pub fn push_bundle_template<T: Template<Output: Bundle> + Send + Sync + 'static>(
        &mut self,
        template: T,
    ) {
        self.push_bundle_template_erased(Box::new(template));
    }

    /// Adds the `template` to the "back" of the [`ResolvedScene`] (it will applied later than earlier [`Template`]s).
    pub fn push_bundle_template_erased(&mut self, template: Box<dyn ErasedBundleTemplate>) {
        self.bundle_templates.push(template);
    }
    /// This will return the existing [`RelatedResolvedScenes`], if it exists. If not, a new empty [`RelatedResolvedScenes`] will be inserted and returned.
    ///
    /// This is used to add new related scenes and read existing related scenes.
    pub fn get_or_insert_related_resolved_scenes<R: Relationship>(
        &mut self,
    ) -> &mut RelatedResolvedScenes {
        self.related
            .entry(TypeId::of::<R>())
            .or_insert_with(RelatedResolvedScenes::new::<R>)
    }

    /// Configures this [`ResolvedScene`] to include the given [`ScenePatch`] cached.
    ///
    /// If this [`ResolvedScene`] already includes a cached scene, it will return [`CachedSceneError::MultipleCached`].
    /// If this [`ResolvedScene`] already has [`Template`]s or related scenes, it will return [`CachedSceneError::LateCached`].
    pub fn include_cached(&mut self, handle: Handle<ScenePatch>) -> Result<(), CachedSceneError> {
        if let Some(cached) = &self.cached {
            return Err(CachedSceneError::MultipleCached {
                id: cached.handle.id().untyped(),
                path: cached.handle.path().cloned(),
            });
        }
        if !(self.component_templates.is_empty() && self.related.is_empty()) {
            return Err(CachedSceneError::LateCached {
                id: handle.id().untyped(),
                path: handle.path().cloned(),
            });
        }
        self.cached = Some(CachedSceneInfo {
            handle,
            duplicate_templates: HashSet::default(),
        });
        Ok(())
    }
}

/// Information about a [`ResolvedScene`]'s cached scene.
#[derive(Debug)]
pub(crate) struct CachedSceneInfo {
    /// The handle of the cached scene.
    pub(crate) handle: Handle<ScenePatch>,
    /// Template types that occur in _both_ the current scene and its cached scene.
    /// This is used to skip insertion of these types when applying the cached
    /// resolved scene.
    pub(crate) duplicate_templates: HashSet<TypeId>,
}

/// Panics if a template has replaced the World of `context`. This must be checked before an error of the template is returned,
/// as the components that are not written yet are dropped then.
fn assert_same_world(context: &TemplateContext, world_id: WorldId) {
    assert_eq!(
        context.entity.world().id(),
        world_id,
        "a template must not replace the World"
    );
}

/// The error returned by [`ResolvedScene::include_cached`].
#[derive(Error, Debug)]
pub enum CachedSceneError {
    /// Caused when attempting to include a second cached scene.
    #[error(
        "Attempted to include a second cached scene (id {id:?}, path: {path:?}), which is not allowed."
    )]
    MultipleCached {
        /// The asset id of the second cached scene.
        id: UntypedAssetId,
        /// The path of the second cached scene.
        path: Option<AssetPath<'static>>,
    },
    /// Caused when attempting to include a cached scene when a [`ResolvedScene`] already has [`Template`]s or related scenes.
    #[error("Attempted to include cached scene (id {id:?}, path: {path:?}), but the resolved scene already has templates. For correctness, the cached scene should always be included first.")]
    LateCached {
        /// The asset id of the cached scene that was included late.
        id: UntypedAssetId,
        /// The path of the cached scene that was included late.
        path: Option<AssetPath<'static>>,
    },
}

/// An error produced when applying a [`ResolvedScene`].
#[derive(Error, Debug)]
pub enum ApplySceneError {
    /// Caused when a [`Template`] fails to build
    #[error("Failed to build a Template in the current Scene: {0}")]
    TemplateBuildError(BevyError),
    /// Caused when the cached [`ResolvedScene`] fails to apply a [`ResolvedScene`].
    #[error("Failed to apply the cached Scene (asset path: \"{cached:?}\"): {error}")]
    CachedSceneApplyError {
        /// The asset path of the cached scene that failed to apply.
        cached: Option<AssetPath<'static>>,
        /// The error that occurred while applying the cached scene.
        error: Box<ApplySceneError>,
    },
    /// Caused when an cached scene is not present.
    #[error("The cached scene (id: {id:?}, path: \"{path:?}\") does not exist.")]
    MissingCachedScene {
        /// The path of the cached scene.
        path: Option<AssetPath<'static>>,
        /// The asset id of the cached scene.
        id: AssetId<ScenePatch>,
    },
    /// Caused when an cached scene has not been resolved yet.
    #[error("The cached scene (id: {id:?}, path: \"{path:?}\") has not been resolved yet.")]
    UnresolvedCachedScene {
        /// The path of the cached scene.
        path: Option<AssetPath<'static>>,
        /// The asset id of the cached scene.
        id: AssetId<ScenePatch>,
    },
    /// Caused when a related [`ResolvedScene`] fails to apply.
    #[error(
        "Failed to apply the related {relationship_type_name} Scene at index {index}: {error}"
    )]
    RelatedSceneError {
        /// The type name of the relationship.
        relationship_type_name: &'static str,
        /// The index of the related scene that failed to apply.
        index: usize,
        /// The error that occurred when applying the related scene.
        error: Box<ApplySceneError>,
    },
}

/// A collection of [`ResolvedScene`]s that are related to a given [`ResolvedScene`] by a [`Relationship`].
/// Each [`ResolvedScene`] added here will be spawned as a new [`Entity`] when the "parent" [`ResolvedScene`] is spawned.
pub struct RelatedResolvedScenes {
    /// The related resolved scenes. Each entry in the list corresponds to a new related entity that will be spawned with the given scene.
    pub scenes: Vec<ResolvedScene>,
    /// The function that will be called to add the relationship to the spawned related scene.
    insert_relationship: unsafe fn(&mut BundleWriter, &mut ComponentsRegistrator, target: Entity),
    /// The function that will be called to add the relationship target to the spawned scene with the given capacity.
    insert_relationship_target: unsafe fn(&mut BundleWriter, &mut ComponentsRegistrator, usize),
    /// The type name of the relationship. This is used for more helpful error message.
    pub relationship_name: &'static str,
}

impl core::fmt::Debug for RelatedResolvedScenes {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ResolvedRelatedScenes")
            .field("scenes", &self.scenes)
            .finish()
    }
}

impl RelatedResolvedScenes {
    /// Creates a new empty [`RelatedResolvedScenes`] for the given relationship type.
    pub fn new<R: Relationship>() -> Self {
        Self {
            scenes: Vec::new(),
            insert_relationship: |bundle_writer, components_registrator, target| {
                // SAFETY: caller ensures bundler_writer is always used with the same World
                unsafe { bundle_writer.push_component(components_registrator, R::from(target)) };
            },
            insert_relationship_target: |bundle_writer, components_registrator, capacity| {
                let relationship_target =
                    <<R as Relationship>::RelationshipTarget as RelationshipTarget>::with_capacity(
                        capacity,
                    );
                // SAFETY: caller ensures bundler_writer is always used with the same World
                unsafe {
                    bundle_writer.push_component(components_registrator, relationship_target);
                };
            },
            relationship_name: core::any::type_name::<R>(),
        }
    }
}

/// A type-erased, object-safe, downcastable version of [`Template`] that produces a [`Component`], which will be added to the
/// given [`BundleWriter`].
pub trait ErasedTemplate: Any + Send + Sync {
    /// Applies this template to the given `entity`.
    ///
    /// # Safety
    ///
    /// `bundle_writer` must either be empty or only contain components registered with the World of `context`.
    ///
    /// Safe code can replace the World of `context`. If it is another one after this call, the components in `bundle_writer`
    /// must not be written or dropped.
    ///
    /// This is intended to be used by a scene system in a scoped / controlled / easily verifiable context.
    /// If you are calling it outside of that context, you are almost certainly doing something wrong!
    unsafe fn apply(
        &self,
        context: &mut TemplateContext,
        bundle_writer: &mut BundleWriter,
    ) -> Result<(), BevyError>;

    /// Clones this template. See [`Clone`].
    fn clone_template(&self) -> Box<dyn ErasedTemplate>;
}

impl<T: Template<Output: SceneEffect> + Send + Sync + 'static> ErasedTemplate for T {
    unsafe fn apply(
        &self,
        context: &mut TemplateContext,
        bundle_writer: &mut BundleWriter,
    ) -> Result<(), BevyError> {
        let output = self.build_template(context)?;
        // SAFETY: the caller follows the contract of this function, which is the same
        unsafe { output.apply(context, bundle_writer) };
        Ok(())
    }

    fn clone_template(&self) -> Box<dyn ErasedTemplate> {
        Box::new(Template::clone_template(self))
    }
}

/// Something that has an effect on the final applied scene. This is usually a [`Component`].
pub trait SceneEffect {
    /// Applies the scene effect to the current context. This must not replace the entity of `context`.
    ///
    /// # Safety
    ///
    /// `bundle_writer` must only contain components that were pushed for `context`. If the World of `context` is not the one
    /// that they were registered with, before or after this call, they must not be written or dropped.
    unsafe fn apply(self, context: &mut TemplateContext, bundle_writer: &mut BundleWriter);
}

/// A scene effect that does nothing.
pub struct EmptySceneEffect;

impl SceneEffect for EmptySceneEffect {
    #[inline]
    unsafe fn apply(self, _context: &mut TemplateContext, _bundle_writer: &mut BundleWriter) {}
}

impl<C: Component> SceneEffect for C {
    unsafe fn apply(self, context: &mut TemplateContext, bundle_writer: &mut BundleWriter) {
        // SAFETY: world_mut is only used to register components, which does not affect entity location
        let mut components = unsafe { context.entity.world_mut().components_registrator() };
        // SAFETY: The caller only uses the components in `bundle_writer` if they are all registered with the same World.
        unsafe { bundle_writer.push_component(&mut components, self) };
    }
}

/// A type-erased, object-safe, downcastable version of [`Template`] that produces a [`Bundle`], which will be added
/// immediately to a given `entity`.
pub trait ErasedBundleTemplate: Any + Send + Sync {
    /// Applies this template to the given `entity`.
    fn apply(&self, context: &mut TemplateContext) -> Result<(), BevyError>;

    /// Clones this template. See [`Clone`].
    fn clone_template(&self) -> Box<dyn ErasedBundleTemplate>;
}

impl<T: Template<Output: Bundle> + Send + Sync + 'static> ErasedBundleTemplate for T {
    fn apply(&self, context: &mut TemplateContext) -> Result<(), BevyError> {
        let bundle = self.build_template(context)?;
        context.entity.insert(bundle);
        Ok(())
    }

    fn clone_template(&self) -> Box<dyn ErasedBundleTemplate> {
        Box::new(Template::clone_template(self))
    }
}

/// A filter to skip the template for a given `TypeId`
trait SkipTemplate {
    /// Returns true if the template with `type_id` should be skipped.
    fn should_skip(&self, type_id: TypeId) -> bool;
}

impl SkipTemplate for &HashSet<TypeId> {
    #[inline]
    fn should_skip(&self, type_id: TypeId) -> bool {
        self.contains(&type_id)
    }
}

impl SkipTemplate for () {
    #[inline]
    fn should_skip(&self, _type_id: TypeId) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::template::template;

    #[derive(Component)]
    struct Number(u32);

    fn other_entity() -> EntityWorldMut<'static> {
        Box::leak(Box::new(World::new())).spawn_empty()
    }

    fn spawn(scene: ResolvedScene) {
        let _ = ResolvedSceneRoot { scene }.spawn(&mut World::new());
    }

    #[test]
    #[should_panic(expected = "a template must not replace the World")]
    fn component_templates_cannot_replace_the_world() {
        let mut scene = ResolvedScene::default();
        scene.push_template(template(|context| {
            *context.entity = other_entity();
            Ok(Number(1))
        }));
        spawn(scene);
    }

    #[test]
    #[should_panic(expected = "a template must not replace the World")]
    fn failing_templates_cannot_replace_the_world() {
        let mut scene = ResolvedScene::default();
        scene.push_template(template(|_| Ok(Number(1))));
        scene.push_template(template(|context| -> Result<Number> {
            context.entity.world_scope(|world| *world = World::new());
            Err("no number".into())
        }));
        spawn(scene);
    }

    #[test]
    #[should_panic(expected = "a template must not replace the World")]
    fn bundle_templates_cannot_replace_the_world() {
        let mut scene = ResolvedScene::default();
        scene.push_template(template(|_| Ok(Number(1))));
        scene.push_bundle_template(template(|context| {
            *context.entity = other_entity();
            Ok(())
        }));
        spawn(scene);
    }

    #[test]
    #[should_panic(expected = "a template must not replace the World")]
    fn scene_effects_cannot_replace_the_world() {
        struct Replace;

        impl SceneEffect for Replace {
            unsafe fn apply(self, context: &mut TemplateContext, _: &mut BundleWriter) {
                *context.entity = other_entity();
            }
        }

        let mut scene = ResolvedScene::default();
        scene.push_template(template(|_| Ok(Number(1))));
        scene.push_template(template(|_| Ok(Replace)));
        spawn(scene);
    }

    #[test]
    fn effects_can_add_other_components() {
        struct Double(u32);

        impl SceneEffect for Double {
            unsafe fn apply(self, context: &mut TemplateContext, bundle_writer: &mut BundleWriter) {
                // SAFETY: the arguments are the ones that were passed in by the caller
                unsafe { Number(self.0 * 2).apply(context, bundle_writer) };
            }
        }

        let mut scene = ResolvedScene::default();
        scene.push_template(template(|_| Ok(Double(4))));
        let mut world = World::new();
        let entity = ResolvedSceneRoot { scene }.spawn(&mut world).unwrap();
        assert_eq!(entity.get::<Number>().unwrap().0, 8);
    }
}
