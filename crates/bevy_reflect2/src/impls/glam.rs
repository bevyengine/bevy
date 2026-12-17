#[cfg(feature = "serde")]
use crate::serde::{ReflectDeserialize, ReflectSerialize};
use crate::{
    self as bevy_reflect2, impl_reflect, kind::FieldKind, kind::Kind, kind::Struct,
    kind::StructField, kind::StructKind, kind::UncoveredBytes, metadata::Metadata,
    type_path::TypePath, type_registry::GetTypeRegistration, type_registry::TypeRegistration,
    type_vtable::clone, type_vtable::debug, type_vtable::partial_eq, type_vtable::set_default,
    type_vtable::TypeVTable, Type, TypeRef, Typed,
};
use core::{alloc::Layout, any::TypeId};
use glam::*;

/// Reflects a glam type that is stored in a SIMD register on some targets. On those targets, the
/// type has no public fields and instead derefs to a `repr(C)` struct, so the field offsets can't
/// be computed with [`offset_of`](core::mem::offset_of). On scalar targets, the type is a `repr(C)`
/// struct with the same fields.
///
/// The fields must cover every byte of the value, except for bytes described by `$uncovered_bytes`
/// (see [`Struct::new`]): [`UncoveredBytes::Zeroed`] if the value has SIMD lanes that are not fields
/// (which are valid when zeroed), or [`UncoveredBytes::Padding`] otherwise. The
/// `simd_field_offsets` test verifies the offsets.
macro_rules! impl_reflect_simd {
    ($ty:ident, $uncovered_bytes:expr, { $($field:ident: $field_ty:ty = $offset:expr),* $(,)? }) => {
        // SAFETY: the fields match the layout of the `repr(C)` struct described above, other bytes
        // are described by `$uncovered_bytes`, and the layout and vtable are derived from `$ty`
        unsafe impl Typed for $ty {
            // SAFETY: the fields match the layout described on this macro
            const TYPE: &'static Type = &unsafe {
                Type::new(
                    TypeId::of::<$ty>(),
                    Kind::Struct(Struct::new(
                        &[$(StructField {
                            name: stringify!($field),
                            offset: $offset,
                            ty: TypeRef(Type::of::<$field_ty>),
                            default: None,
                            metadata: Metadata::EMPTY,
                        }),*],
                        FieldKind::Named,
                        StructKind::Struct,
                        &[],
                        $uncovered_bytes,
                    )),
                    Some(Layout::new::<$ty>()),
                    TypeVTable {
                        set_default: Some(set_default::<$ty>),
                        clone: Some(clone::<$ty>),
                        debug: Some(debug::<$ty>),
                        partial_eq: Some(partial_eq::<$ty>),
                        ..TypeVTable::new::<$ty>()
                    },
                    TypePath::new_static(
                        concat!("glam::", stringify!($ty)),
                        stringify!($ty),
                        0..stringify!($ty).len(),
                        Some(0.."glam".len()),
                        Some(0.."glam".len()),
                    ),
                )
            };
        }

        impl GetTypeRegistration for $ty {
            fn get_type_registration() -> TypeRegistration {
                #[cfg_attr(not(feature = "serde"), expect(unused_mut, reason = "only used by serde type data"))]
                let mut registration = TypeRegistration::of::<Self>();
                #[cfg(feature = "serde")]
                {
                    registration.register_type_data::<ReflectSerialize, Self>();
                    registration.register_type_data::<ReflectDeserialize, Self>();
                }
                registration
            }
        }
    };
}

const F32: usize = size_of::<f32>();

// On SIMD targets, the 4th lane of `Vec3A` is part of the value, but is not a field. On scalar
// targets, it is padding.
impl_reflect_simd!(Vec3A, UncoveredBytes::Zeroed, {
    x: f32 = 0,
    y: f32 = F32,
    z: f32 = 2 * F32,
});
impl_reflect_simd!(Vec4, UncoveredBytes::Padding, {
    x: f32 = 0,
    y: f32 = F32,
    z: f32 = 2 * F32,
    w: f32 = 3 * F32,
});
impl_reflect_simd!(Quat, UncoveredBytes::Padding, {
    x: f32 = 0,
    y: f32 = F32,
    z: f32 = 2 * F32,
    w: f32 = 3 * F32,
});
impl_reflect_simd!(Mat2, UncoveredBytes::Padding, {
    x_axis: Vec2 = 0,
    y_axis: Vec2 = size_of::<Vec2>(),
});

impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct IVec2 {
        x: i32,
        y: i32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct IVec3 {
        x: i32,
        y: i32,
        z: i32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct IVec4 {
        x: i32,
        y: i32,
        z: i32,
        w: i32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I8Vec2 {
        x: i8,
        y: i8,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I8Vec3 {
        x: i8,
        y: i8,
        z: i8,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I8Vec4 {
        x: i8,
        y: i8,
        z: i8,
        w: i8,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I16Vec2 {
        x: i16,
        y: i16,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I16Vec3 {
        x: i16,
        y: i16,
        z: i16,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I16Vec4 {
        x: i16,
        y: i16,
        z: i16,
        w: i16,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I64Vec2 {
        x: i64,
        y: i64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I64Vec3 {
        x: i64,
        y: i64,
        z: i64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct I64Vec4 {
        x: i64,
        y: i64,
        z: i64,
        w: i64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct UVec2 {
        x: u32,
        y: u32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct UVec3 {
        x: u32,
        y: u32,
        z: u32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct UVec4 {
        x: u32,
        y: u32,
        z: u32,
        w: u32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U8Vec2 {
        x: u8,
        y: u8,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U8Vec3 {
        x: u8,
        y: u8,
        z: u8,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U8Vec4 {
        x: u8,
        y: u8,
        z: u8,
        w: u8,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U16Vec2 {
        x: u16,
        y: u16,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U16Vec3 {
        x: u16,
        y: u16,
        z: u16,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U16Vec4 {
        x: u16,
        y: u16,
        z: u16,
        w: u16,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U64Vec2 {
        x: u64,
        y: u64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U64Vec3 {
        x: u64,
        y: u64,
        z: u64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, Hash, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct U64Vec4 {
        x: u64,
        y: u64,
        z: u64,
        w: u64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Vec2 {
        x: f32,
        y: f32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Vec3 {
        x: f32,
        y: f32,
        z: f32,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct BVec2 {
        x: bool,
        y: bool,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct BVec3 {
        x: bool,
        y: bool,
        z: bool,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct BVec4 {
        x: bool,
        y: bool,
        z: bool,
        w: bool,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DVec2 {
        x: f64,
        y: f64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DVec3 {
        x: f64,
        y: f64,
        z: f64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DVec4 {
        x: f64,
        y: f64,
        z: f64,
        w: f64,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Mat3 {
        x_axis: Vec3,
        y_axis: Vec3,
        z_axis: Vec3,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Mat3A {
        x_axis: Vec3A,
        y_axis: Vec3A,
        z_axis: Vec3A,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Mat4 {
        x_axis: Vec4,
        y_axis: Vec4,
        z_axis: Vec4,
        w_axis: Vec4,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DMat2 {
        x_axis: DVec2,
        y_axis: DVec2,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DMat3 {
        x_axis: DVec3,
        y_axis: DVec3,
        z_axis: DVec3,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DMat4 {
        x_axis: DVec4,
        y_axis: DVec4,
        z_axis: DVec4,
        w_axis: DVec4,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Affine2 {
        matrix2: Mat2,
        translation: Vec2,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Affine3 {
        matrix3: Mat3,
        translation: Vec3,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct Affine3A {
        matrix3: Mat3A,
        translation: Vec3A,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DAffine2 {
        matrix2: DMat2,
        translation: DVec2,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DAffine3 {
        matrix3: DMat3,
        translation: DVec3,
    }
);
impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default, #[cfg(feature = "serde")] Serialize, #[cfg(feature = "serde")] Deserialize)]
    #[type_path = "glam"]
    struct DQuat {
        x: f64,
        y: f64,
        z: f64,
        w: f64,
    }
);

impl_reflect!(
    #[reflect(Clone, Debug, PartialEq, Default)]
    #[type_path = "glam"]
    enum EulerRot {
        ZYX,
        ZXY,
        YXZ,
        YZX,
        XYZ,
        XZY,
        ZYZ,
        ZXZ,
        YXY,
        YZY,
        XYX,
        XZX,
        ZYXEx,
        ZXYEx,
        YXZEx,
        YZXEx,
        XYZEx,
        XZYEx,
        ZYZEx,
        ZXZEx,
        YXYEx,
        YZYEx,
        XYXEx,
        XZXEx,
    }
);

impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::glam::BVec3A
);
impl_reflect!(
    #[reflect(
        Clone,
        Debug,
        Default,
        #[cfg(feature = "serde")] Serialize,
        #[cfg(feature = "serde")] Deserialize,
    )]
    ::glam::BVec4A
);

#[cfg(test)]
mod tests {
    use crate::{Reflect, Typed};
    use alloc::format;
    use core::ptr;
    use glam::*;

    /// Returns the offset of `field` within `value`.
    fn offset_of<T, F>(value: &T, field: &F) -> usize {
        ptr::from_ref(field).addr() - ptr::from_ref(value).addr()
    }

    #[test]
    fn simd_field_offsets() {
        let check = |ty: &crate::Type, offsets: &[usize]| {
            let crate::kind::Kind::Struct(struct_type) = ty.kind() else {
                panic!("expected struct kind");
            };
            let actual = struct_type
                .fields()
                .iter()
                .map(|field| field.offset)
                .collect::<alloc::vec::Vec<_>>();
            assert_eq!(actual, offsets, "{}", ty.type_path().full());
        };
        let v = Vec3A::ZERO;
        check(
            Vec3A::TYPE,
            &[
                offset_of(&v, &v.x),
                offset_of(&v, &v.y),
                offset_of(&v, &v.z),
            ],
        );
        let v = Vec4::ZERO;
        check(
            Vec4::TYPE,
            &[
                offset_of(&v, &v.x),
                offset_of(&v, &v.y),
                offset_of(&v, &v.z),
                offset_of(&v, &v.w),
            ],
        );
        let v = Quat::IDENTITY;
        check(
            Quat::TYPE,
            &[
                offset_of(&v, &v.x),
                offset_of(&v, &v.y),
                offset_of(&v, &v.z),
                offset_of(&v, &v.w),
            ],
        );
        let v = Mat2::IDENTITY;
        check(
            Mat2::TYPE,
            &[offset_of(&v, &v.x_axis), offset_of(&v, &v.y_axis)],
        );
    }

    #[test]
    fn vec3_fields() {
        let mut v = vec3(1.0, 2.0, 3.0);
        let reflect = &mut v as &mut dyn Reflect;
        assert_eq!(reflect.ty().type_path().full(), "glam::Vec3");
        *reflect
            .struct_mut()
            .unwrap()
            .field_mut(1)
            .unwrap()
            .downcast_mut::<f32>()
            .unwrap() = 20.0;
        assert_eq!(v, vec3(1.0, 20.0, 3.0));
        assert_eq!(
            (&v as &dyn Reflect)
                .reflect_partial_eq(&vec3(1.0, 20.0, 3.0))
                .ok(),
            Some(true)
        );
    }

    #[test]
    fn simd_types() {
        let mut v = vec4(1.0, 2.0, 3.0, 4.0);
        let reflect = &mut v as &mut dyn Reflect;
        *reflect
            .struct_mut()
            .unwrap()
            .field_mut(3)
            .unwrap()
            .downcast_mut::<f32>()
            .unwrap() = 40.0;
        assert_eq!(v, vec4(1.0, 2.0, 3.0, 40.0));

        let q = Quat::from_xyzw(0.0, 0.0, 1.0, 0.0);
        let z = (&q as &dyn Reflect).struct_ref().unwrap().field(2).unwrap();
        assert_eq!(z.downcast_ref::<f32>(), Some(&1.0));

        let mut values = [1.0f32, 2.0, 3.0].into_iter();
        // SAFETY: every field of `Vec3A` is an `f32`, and each one is initialized
        let value = unsafe {
            Vec3A::TYPE.initialize_struct(|_, ptr| {
                ptr.as_ptr().cast::<f32>().write(values.next().unwrap());
                true
            })
        }
        .unwrap();
        assert_eq!(value.downcast_ref::<Vec3A>(), Some(&vec3a(1.0, 2.0, 3.0)));

        let m = Mat2::IDENTITY;
        let y_axis = (&m as &dyn Reflect).struct_ref().unwrap().field(1).unwrap();
        assert_eq!(y_axis.downcast_ref::<Vec2>(), Some(&Vec2::Y));
    }

    #[test]
    fn euler_rot() {
        let value = EulerRot::XYZ;
        let reflect = &value as &dyn Reflect;
        assert_eq!(reflect.enum_ref().unwrap().variant_type().name, "XYZ");
        assert_eq!(format!("{reflect:?}"), "XYZ");
        let default = EulerRot::TYPE.default().unwrap();
        assert_eq!(
            default.downcast_ref::<EulerRot>(),
            Some(&EulerRot::default())
        );
    }

    #[test]
    fn affine3a() {
        let value = Affine3A::from_translation(vec3(1.0, 2.0, 3.0));
        let reflect = &value as &dyn Reflect;
        let translation = reflect.struct_ref().unwrap().field(1).unwrap();
        assert_eq!(
            translation.downcast_ref::<Vec3A>(),
            Some(&vec3a(1.0, 2.0, 3.0))
        );
        let clone = reflect.reflect_clone().unwrap();
        assert_eq!(clone.downcast_ref::<Affine3A>(), Some(&value));
    }
}
