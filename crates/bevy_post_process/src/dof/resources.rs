use super::{pipeline::CompositePipelineIds, settings::DepthOfFieldUniform};
use bevy_camera::Camera3d;
use bevy_core_pipeline::prepass::MotionVectorPrepass;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::{Has, Or, With},
    system::{Commands, Query, Res, ResMut},
};
use bevy_image::ToExtents;
use bevy_math::UVec2;
use bevy_render::{
    render_resource::{
        Buffer, BufferDescriptor, BufferInitDescriptor, BufferUsages, DrawIndirectArgs,
        PipelineCache, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
        TextureView,
    },
    renderer::{RenderDevice, RenderQueue},
    texture::{CachedTexture, TextureCache},
    view::Msaa,
};
use bevy_utils::default;

/// Pixels of the small image along each side of a tile.
pub(super) const TILE_SIZE: u32 = 8;
/// The format of the textures between the passes.
pub(super) const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The format of how much of the background is guessed.
pub(super) const GUESSED_FORMAT: TextureFormat = TextureFormat::R8Unorm;

/// The format of the small motion vectors: two half floats packed into one number, as not every
/// GPU can write a texture of two half floats from a compute shader.
pub(super) const MOTION_FORMAT: TextureFormat = TextureFormat::R32Uint;

/// The bytes of a `Light` in `light.wesl`.
const LIGHT_SIZE: u64 = 32;
/// There is room for lights in one of this many pixels of the small image. When there are more,
/// which are drawn can change from frame to frame.
const PIXELS_PER_LIGHT: u64 = 8;

/// The textures between the passes.
#[derive(Component)]
pub struct DepthOfFieldTextures {
    pub(super) small_image: CachedTexture,
    /// Without the lights that are drawn separately.
    pub(super) image_without_lights: CachedTexture,
    pub(super) coarse_image: CachedTexture,
    /// See `CoarseLayers` in `gather.wesl`.
    pub(super) coarse_layers: [CachedTexture; 3],
    pub(super) tiles: CachedTexture,
    pub(super) dilated_tiles: CachedTexture,
    pub(super) layers: LayerTextures,
    pub(super) smoothed_layers: LayerTextures,
}

/// See `Layers` in `layers.wesl`.
pub(super) struct LayerTextures {
    pub(super) background: CachedTexture,
    pub(super) foreground: CachedTexture,
    pub(super) guessed: CachedTexture,
}

/// The small image averaged over the frames up to the last one, and up to this one. Only with
/// motion vectors, and without MSAA.
///
/// This doesn't use the [`TextureCache`], which could give a view the history of another.
#[derive(Component)]
pub struct DepthOfFieldHistory {
    textures: [TextureView; 2],
    /// What the passes after `temporal_filter.wesl` use instead of the small image.
    pub(super) filtered_image: TextureView,
    pub(super) small_motion: TextureView,
    size: UVec2,
    /// Which of the textures is of this frame.
    current: usize,
}

impl DepthOfFieldHistory {
    pub(super) fn last(&self) -> &TextureView {
        &self.textures[1 - self.current]
    }

    pub(super) fn current(&self) -> &TextureView {
        &self.textures[self.current]
    }
}

/// The small bright things that `find_lights.wesl` found, and the arguments to draw them.
#[derive(Component)]
pub struct DepthOfFieldLights {
    pub(super) lights: Buffer,
    pub(super) draw_arguments: Buffer,
    small_size: UVec2,
}

fn texture_descriptor(
    label: &'static str,
    size: UVec2,
    format: TextureFormat,
    usage: TextureUsages,
) -> TextureDescriptor<'static> {
    TextureDescriptor {
        label: Some(label),
        size: size.to_extents(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: usage | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }
}

/// Lets the passes read the depth texture.
pub(super) fn configure_depth_usages(mut cameras: Query<&mut Camera3d, With<DepthOfFieldUniform>>) {
    for mut camera in &mut cameras {
        camera.depth_texture_usages.0 |= TextureUsages::TEXTURE_BINDING.bits();
    }
}

/// When the GPU was lost and recovered, removes what was made on the old one.
pub(super) fn remove_lost_resources(
    mut commands: Commands,
    views: Query<Entity, Or<(With<DepthOfFieldHistory>, With<DepthOfFieldLights>)>>,
) {
    for view in &views {
        commands
            .entity(view)
            .remove::<(DepthOfFieldHistory, DepthOfFieldLights)>();
    }
}

pub(super) fn prepare_textures(
    mut commands: Commands,
    device: Res<RenderDevice>,
    mut cache: ResMut<TextureCache>,
    views: Query<(Entity, &DepthOfFieldUniform)>,
) {
    for (view, uniform) in &views {
        let small_size = uniform.small_size();
        let coarse_size = uniform.coarse_size();
        let tile_count = uniform.tile_count();
        let mut storage = |label, size| {
            cache.get(
                &device,
                texture_descriptor(label, size, FORMAT, TextureUsages::STORAGE_BINDING),
            )
        };
        let small_image = storage("dof_small_image", small_size);
        let image_without_lights = storage("dof_image_without_lights", small_size);
        let coarse_image = storage("dof_coarse_image", coarse_size);
        let tiles = storage("dof_tiles", tile_count);
        let dilated_tiles = storage("dof_dilated_tiles", tile_count);
        let coarse_layers = [
            "dof_coarse_background",
            "dof_coarse_foreground",
            "dof_coarse_guess",
        ]
        .map(|label| {
            let usage = TextureUsages::RENDER_ATTACHMENT;
            cache.get(
                &device,
                texture_descriptor(label, coarse_size, FORMAT, usage),
            )
        });
        let mut attachment = |label, format| {
            cache.get(
                &device,
                texture_descriptor(label, small_size, format, TextureUsages::RENDER_ATTACHMENT),
            )
        };
        commands.entity(view).insert(DepthOfFieldTextures {
            small_image,
            image_without_lights,
            coarse_image,
            coarse_layers,
            tiles,
            dilated_tiles,
            layers: LayerTextures {
                background: attachment("dof_background", FORMAT),
                foreground: attachment("dof_foreground", FORMAT),
                guessed: attachment("dof_guessed", GUESSED_FORMAT),
            },
            smoothed_layers: LayerTextures {
                background: attachment("dof_smoothed_background", FORMAT),
                foreground: attachment("dof_smoothed_foreground", FORMAT),
                guessed: attachment("dof_smoothed_guessed", GUESSED_FORMAT),
            },
        });
    }
}

pub(super) fn prepare_history(
    mut commands: Commands,
    device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mut views: Query<(
        Entity,
        &DepthOfFieldUniform,
        &CompositePipelineIds,
        &Msaa,
        Has<MotionVectorPrepass>,
        Option<&mut DepthOfFieldHistory>,
    )>,
) {
    for (view, uniform, composite, msaa, has_motion_vectors, history) in &mut views {
        // While the pipeline isn't ready nothing is drawn, and the history would fall behind.
        let is_ready = [composite.composite, composite.draw_lights]
            .iter()
            .all(|&id| pipeline_cache.get_render_pipeline(id).is_some());
        if !has_motion_vectors || *msaa != Msaa::Off || !is_ready {
            if history.is_some() {
                commands.entity(view).remove::<DepthOfFieldHistory>();
            }
            continue;
        }
        let size = uniform.small_size();
        if let Some(mut history) = history
            && history.size == size
        {
            history.current = 1 - history.current;
            continue;
        }
        // New textures are all 0, which `temporal_filter.wesl` takes for no history.
        let texture = |label, format| {
            device
                .create_texture(&texture_descriptor(
                    label,
                    size,
                    format,
                    TextureUsages::STORAGE_BINDING,
                ))
                .create_view(&default())
        };
        commands.entity(view).insert(DepthOfFieldHistory {
            textures: ["dof_history_a", "dof_history_b"].map(|label| texture(label, FORMAT)),
            filtered_image: texture("dof_filtered_image", FORMAT),
            small_motion: texture("dof_small_motion", MOTION_FORMAT),
            size,
            current: 0,
        });
    }
}

pub(super) fn prepare_lights(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<(Entity, &DepthOfFieldUniform, Option<&DepthOfFieldLights>)>,
) {
    // Four corners each, and no lights yet.
    let arguments = DrawIndirectArgs {
        vertex_count: 4,
        ..default()
    };
    for (view, uniform, lights) in &views {
        let small_size = uniform.small_size();
        if let Some(lights) = lights
            && lights.small_size == small_size
        {
            queue.write_buffer(&lights.draw_arguments, 0, arguments.as_bytes());
            continue;
        }
        let pixels = small_size.x as u64 * small_size.y as u64;
        commands.entity(view).insert(DepthOfFieldLights {
            lights: device.create_buffer(&BufferDescriptor {
                label: Some("dof_lights"),
                size: pixels.div_ceil(PIXELS_PER_LIGHT) * LIGHT_SIZE,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            draw_arguments: device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("dof_draw_arguments"),
                contents: arguments.as_bytes(),
                usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            }),
            small_size,
        });
    }
}
