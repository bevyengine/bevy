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

/// In pixels of the downsampled image. With tiles of half this size, `dilate.wesl` would read 16
/// times as many of them. Larger tiles would extend the slow part of `gather.wesl` to more pixels
/// that no foreground blur reaches.
pub(super) const TILE_SIZE: u32 = 8;
pub(super) const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
pub(super) const GUESSED_FORMAT: TextureFormat = TextureFormat::R8Unorm;

/// Must match `Light` in `light.wesl`.
const LIGHT_SIZE: u64 = 32;
/// If the buffer is full, the lights that are left out change every frame, which flickers. With 128
/// pixels per light, a street with strings of lights fills the buffer. With 8, it takes half as
/// much memory as the downsampled image.
const PIXELS_PER_LIGHT: u64 = 8;

#[derive(Component)]
pub struct DepthOfFieldTextures {
    pub(super) downsampled_image: CachedTexture,
    pub(super) image_without_lights: CachedTexture,
    pub(super) tiles: CachedTexture,
    pub(super) dilated_tiles: CachedTexture,
    pub(super) layers: LayerTextures,
    pub(super) smoothed_layers: LayerTextures,
}

/// Must match `Layers` in `layers.wesl`.
pub(super) struct LayerTextures {
    pub(super) background: CachedTexture,
    pub(super) foreground: CachedTexture,
    pub(super) guessed: CachedTexture,
}

/// These textures don't come from the [`TextureCache`], because it could return the history of
/// another view.
#[derive(Component)]
pub struct DepthOfFieldHistory {
    textures: [TextureView; 2],
    pub(super) filtered_image: TextureView,
    size: UVec2,
    current_index: usize,
}

impl DepthOfFieldHistory {
    pub(super) fn last(&self) -> &TextureView {
        &self.textures[1 - self.current_index]
    }

    pub(super) fn current(&self) -> &TextureView {
        &self.textures[self.current_index]
    }
}

#[derive(Component)]
pub struct DepthOfFieldLights {
    pub(super) lights: Buffer,
    pub(super) draw_arguments: Buffer,
    downsampled_size: UVec2,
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

pub(super) fn configure_depth_usages(mut cameras: Query<&mut Camera3d, With<DepthOfFieldUniform>>) {
    for mut camera in &mut cameras {
        camera.depth_texture_usages.0 |= TextureUsages::TEXTURE_BINDING.bits();
    }
}

pub(super) fn remove_resources_of_lost_device(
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
        let downsampled_size = uniform.downsampled_size();
        let tile_count = uniform.tile_count();
        let mut storage = |label, size| {
            cache.get(
                &device,
                texture_descriptor(label, size, FORMAT, TextureUsages::STORAGE_BINDING),
            )
        };
        let downsampled_image = storage("dof_downsampled_image", downsampled_size);
        let image_without_lights = storage("dof_image_without_lights", downsampled_size);
        let tiles = storage("dof_tiles", tile_count);
        let dilated_tiles = storage("dof_dilated_tiles", tile_count);
        let mut attachment = |label, format| {
            cache.get(
                &device,
                texture_descriptor(
                    label,
                    downsampled_size,
                    format,
                    TextureUsages::RENDER_ATTACHMENT,
                ),
            )
        };
        commands.entity(view).insert(DepthOfFieldTextures {
            downsampled_image,
            image_without_lights,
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
        // Nothing is rendered while the pipelines for a changed view are compiling, so the history
        // would become outdated.
        let is_ready = [composite.composite, composite.draw_lights]
            .iter()
            .all(|&id| pipeline_cache.get_render_pipeline(id).is_some());
        if !has_motion_vectors || *msaa != Msaa::Off || !is_ready {
            if history.is_some() {
                commands.entity(view).remove::<DepthOfFieldHistory>();
            }
            continue;
        }
        let size = uniform.downsampled_size();
        if let Some(mut history) = history
            && history.size == size
        {
            history.current_index = 1 - history.current_index;
            continue;
        }
        let texture = |label| {
            device
                .create_texture(&texture_descriptor(
                    label,
                    size,
                    FORMAT,
                    TextureUsages::STORAGE_BINDING,
                ))
                .create_view(&default())
        };
        commands.entity(view).insert(DepthOfFieldHistory {
            textures: ["dof_history_a", "dof_history_b"].map(&texture),
            filtered_image: texture("dof_filtered_image"),
            size,
            current_index: 0,
        });
    }
}

pub(super) fn prepare_lights(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<(Entity, &DepthOfFieldUniform, Option<&DepthOfFieldLights>)>,
) {
    let arguments = DrawIndirectArgs {
        vertex_count: 4,
        // Incremented by `find_lights.wesl`.
        instance_count: 0,
        ..default()
    };
    for (view, uniform, lights) in &views {
        let downsampled_size = uniform.downsampled_size();
        if let Some(lights) = lights
            && lights.downsampled_size == downsampled_size
        {
            queue.write_buffer(&lights.draw_arguments, 0, arguments.as_bytes());
            continue;
        }
        let pixels = downsampled_size.x as u64 * downsampled_size.y as u64;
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
            downsampled_size,
        });
    }
}
