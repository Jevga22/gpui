//! Keeps the picture behind a window's contents, such as the wallpaper of a chat.
//!
//! Without a GPU, sampling an image for every pixel of a window can cost more than everything
//! drawn over it. The pixels stay the same while the contents scroll, so copying them is enough.

use gpui::{
    Bounds, ContentMask, Corners, DamageRegion, PolychromeSprite, PrimitiveBatch, Quad,
    ScaledPixels, Scene, TransformationMatrix,
};

/// A smaller part of the target than one in this many isn't worth a texture.
const MIN_SHARE: i64 = 4;

/// How many times an image is drawn in full, or as many pixels of it, before it is kept.
const DRAWS_BEFORE_KEEPING: i64 = 4;

/// Where the image of a [`Backdrop`] is in the order of a scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BackdropPlacement {
    /// The pixels that the image covers.
    pub(super) region: DamageRegion,
    /// Its index in [`Scene::polychrome_sprites`].
    pub(super) sprite: usize,
    /// How many quads are below it.
    pub(super) quads: usize,
}

impl BackdropPlacement {
    /// Finds the lowest image that covers a large part of `target`, if the pixels that it covers
    /// show only quads and the image.
    pub(super) fn find(scene: &Scene, target: DamageRegion) -> Option<Self> {
        let mut quads = 0;
        let mut below = Vec::new();
        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Quads(range) => quads = range.end,
                PrimitiveBatch::Shadows(range) => {
                    below.extend(scene.shadows[range].iter().map(|it| it.content_mask.bounds));
                }
                PrimitiveBatch::Paths(range) => below.extend(scene.paths[range].iter().map(|it| {
                    let mask = it.content_mask();
                    it.bounds().intersect(&mask.bounds)
                })),
                PrimitiveBatch::Underlines(range) => {
                    below.extend(
                        scene.underlines[range]
                            .iter()
                            .map(|it| it.content_mask.bounds),
                    );
                }
                PrimitiveBatch::MonochromeSprites { range, .. } => {
                    below.extend(
                        scene.monochrome_sprites[range].iter().map(|it| {
                            glyph_bounds(&it.bounds, &it.content_mask, &it.transformation)
                        }),
                    );
                }
                PrimitiveBatch::SubpixelSprites { range, .. } => {
                    below.extend(
                        scene.subpixel_sprites[range].iter().map(|it| {
                            glyph_bounds(&it.bounds, &it.content_mask, &it.transformation)
                        }),
                    );
                }
                PrimitiveBatch::PolychromeSprites { range, .. } => {
                    for sprite in range {
                        let image = &scene.polychrome_sprites[sprite];
                        let shown = image.bounds.intersect(&image.content_mask.bounds);
                        match covered_pixels(image, &shown, target) {
                            Some(region) => {
                                let placement = Self {
                                    region,
                                    sprite,
                                    quads,
                                };
                                return (!below.iter().any(|it| touches(it, region)))
                                    .then_some(placement);
                            }
                            None => below.push(shown),
                        }
                    }
                }
                PrimitiveBatch::Customs(_)
                | PrimitiveBatch::Surfaces(_)
                | PrimitiveBatch::NativeViews(_) => return None,
            }
        }
        None
    }
}

fn glyph_bounds(
    bounds: &Bounds<ScaledPixels>,
    mask: &ContentMask<ScaledPixels>,
    transformation: &TransformationMatrix,
) -> Bounds<ScaledPixels> {
    if *transformation == TransformationMatrix::unit() {
        bounds.intersect(&mask.bounds)
    } else {
        mask.bounds
    }
}

/// The pixels of a large image, unless it covers some of them in part.
fn covered_pixels(
    image: &PolychromeSprite,
    shown: &Bounds<ScaledPixels>,
    target: DamageRegion,
) -> Option<DamageRegion> {
    if image.corner_radii != Corners::default() {
        return None;
    }
    let edges = [
        shown.left().as_f32().max(target.left as f32),
        shown.top().as_f32().max(target.top as f32),
        shown.right().as_f32().min(target.right as f32),
        shown.bottom().as_f32().min(target.bottom as f32),
    ];
    if edges.iter().any(|edge| edge.fract() != 0.0) {
        return None;
    }
    let [left, top, right, bottom] = edges.map(|edge| edge as i32);
    let region = DamageRegion {
        left,
        top,
        right,
        bottom,
    };
    (!region.is_empty() && region.area() * MIN_SHARE >= target.area()).then_some(region)
}

/// Whether antialiased edges of `bounds` can reach into `region`.
fn touches(bounds: &Bounds<ScaledPixels>, region: DamageRegion) -> bool {
    !bounds.is_empty()
        && bounds.left().as_f32() - 1.0 < region.right as f32
        && bounds.right().as_f32() + 1.0 > region.left as f32
        && bounds.top().as_f32() - 1.0 < region.bottom as f32
        && bounds.bottom().as_f32() + 1.0 > region.top as f32
}

fn quads_below<'a>(scene: &'a Scene, at: &BackdropPlacement) -> impl Iterator<Item = Quad> + 'a {
    let region = at.region;
    scene.quads[..at.quads]
        .iter()
        .filter(move |quad| touches(&quad.bounds.intersect(&quad.content_mask.bounds), region))
        .map(|quad| Quad { order: 0, ..*quad })
}

fn image(scene: &Scene, at: &BackdropPlacement) -> PolychromeSprite {
    PolychromeSprite {
        order: 0,
        ..scene.polychrome_sprites[at.sprite]
    }
}

/// An image of a window that was in its latest frame, with everything below it.
pub(super) struct Backdrop {
    clear_color: [f32; 4],
    region: DamageRegion,
    quads: Vec<Quad>,
    image: PolychromeSprite,
    /// How many pixels were drawn before the image was kept.
    drawn: i64,
    /// A texture as large as the target, once the image is worth it.
    pub(super) texture: Option<wgpu::Texture>,
}

impl Backdrop {
    /// A backdrop that isn't kept yet.
    pub(super) fn new(scene: &Scene, at: &BackdropPlacement, clear_color: [f32; 4]) -> Self {
        Self {
            clear_color,
            region: at.region,
            quads: quads_below(scene, at).collect(),
            image: image(scene, at),
            drawn: 0,
            texture: None,
        }
    }

    /// The image, without its order in the scene.
    pub(super) fn image(&self) -> &PolychromeSprite {
        &self.image
    }

    /// Whether the pixels at `at` are still the same.
    pub(super) fn shows(
        &self,
        scene: &Scene,
        at: &BackdropPlacement,
        clear_color: [f32; 4],
    ) -> bool {
        self.clear_color == clear_color
            && self.region == at.region
            && self.image == image(scene, at)
            && quads_below(scene, at).eq(self.quads.iter().copied())
    }

    /// Counts `pixels` that are about to be drawn, and returns whether to keep the image instead.
    pub(super) fn is_worth_keeping(&mut self, pixels: i64) -> bool {
        self.drawn = self.drawn.saturating_add(pixels);
        self.drawn > self.region.area().saturating_mul(DRAWS_BEFORE_KEEPING)
    }

    /// The image and the quads below it on their own.
    pub(super) fn scene(&self) -> Scene {
        let mut scene = Scene::default();
        for quad in &self.quads {
            scene.insert_primitive(*quad);
        }
        scene.insert_primitive(self.image);
        scene.finish();
        scene
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use gpui::{
        AtlasTextureId, AtlasTextureKind, AtlasTile, Primitive, Shadow, TileId, black, point, red,
        size,
    };

    const TARGET: DamageRegion = DamageRegion {
        left: 0,
        top: 0,
        right: 200,
        bottom: 100,
    };

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds::new(point(x.into(), y.into()), size(width.into(), height.into()))
    }

    fn quad(bounds: Bounds<ScaledPixels>) -> Quad {
        Quad {
            bounds,
            content_mask: ContentMask { bounds },
            background: red().into(),
            ..Quad::default()
        }
    }

    fn picture(bounds: Bounds<ScaledPixels>) -> PolychromeSprite {
        PolychromeSprite {
            order: 0,
            corner_curve: Default::default(),
            pad: 0,
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Polychrome,
                },
                tile_id: TileId(0),
                padding: 0,
                bounds: Bounds::default(),
            },
            grayscale: false.into(),
            opacity: 1.0,
            bounds,
            content_mask: ContentMask { bounds },
            corner_radii: Corners::default(),
        }
    }

    fn found(primitives: impl IntoIterator<Item = Primitive>) -> Option<BackdropPlacement> {
        let mut scene = Scene::default();
        for primitive in primitives {
            scene.insert_primitive(primitive);
        }
        scene.finish();
        BackdropPlacement::find(&scene, TARGET)
    }

    #[test]
    fn a_backdrop_is_a_large_image_over_nothing_but_quads() {
        let window = quad(bounds(0.0, 0.0, 200.0, 100.0));
        let wallpaper = picture(bounds(50.0, -10.0, 200.0, 200.0));
        let region = DamageRegion { left: 50, ..TARGET };
        let avatar = |x| picture(bounds(x, 10.0, 20.0, 20.0));
        assert_eq!(
            found([window.into(), avatar(4.0).into(), wallpaper.into()]),
            Some(BackdropPlacement {
                region,
                sprite: 1,
                quads: 1
            })
        );
        assert_eq!(
            found([
                wallpaper.into(),
                quad(bounds(60.0, 20.0, 40.0, 40.0)).into()
            ]),
            Some(BackdropPlacement {
                region,
                sprite: 0,
                quads: 0
            })
        );
        assert_eq!(
            found([window.into(), avatar(60.0).into(), wallpaper.into()]),
            None
        );
        assert_eq!(found([window.into(), avatar(60.0).into()]), None);
    }

    #[test]
    fn an_image_that_covers_some_pixels_in_part_is_not_a_backdrop() {
        assert_eq!(
            found([picture(bounds(0.5, 0.0, 199.5, 100.0)).into()]),
            None
        );
        let mut rounded = picture(bounds(0.0, 0.0, 200.0, 100.0));
        rounded.corner_radii = Corners::all(8.0.into());
        assert_eq!(found([rounded.into()]), None);
        assert!(found([picture(bounds(-0.5, 0.0, 201.0, 100.0)).into()]).is_some());
    }

    #[test]
    fn a_shadow_below_an_image_keeps_it_from_being_a_backdrop() {
        let mask = |bounds| ContentMask { bounds };
        let shadow = |content_mask| Shadow {
            order: 0,
            blur_radius: 4.0.into(),
            bounds: bounds(20.0, 20.0, 40.0, 40.0),
            corner_radii: Corners::default(),
            content_mask,
            color: black(),
            shape_bounds: bounds(20.0, 20.0, 40.0, 40.0),
            shape_corner_radii: Corners::default(),
            inset: false.into(),
            corner_curve: Default::default(),
            pad: 0,
        };
        let wallpaper = picture(bounds(100.0, 0.0, 100.0, 100.0));
        let beside = shadow(mask(bounds(0.0, 0.0, 90.0, 100.0)));
        let under = shadow(mask(bounds(0.0, 0.0, 200.0, 100.0)));
        assert!(found([beside.into(), wallpaper.into()]).is_some());
        assert_eq!(found([under.into(), wallpaper.into()]), None);
    }
}
