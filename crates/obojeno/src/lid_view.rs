//! Drawing the lid animation: as the MacBook closes, the wallpaper's edges
//! soften, darkness comes down from the top over everything and the
//! wallpaper blurs and sinks toward the bottom. `lid` feeds it the progress.
//!
//! At progress 0 the windows show the wallpaper exactly as the desktop
//! does, so they appear and go without a visible change. Both appear
//! together, and only with the wallpaper and its blurred copies in place.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSColor, NSScreen, NSWindow, NSWorkspace};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGImage, CGImageAlphaInfo};
use objc2_quartz_core::{
    CAGradientLayer, CALayer, CATransaction, CATransform3D, kCAGradientLayerRadial,
};

use crate::imageio::{self, Bitmap, LayerPixels};
use crate::layers::{self, Layer};
use crate::screen_images;
use crate::transition::Placement;
use image::RgbaImage;

/// How much of the top and sides the soft edges fade out.
const FEATHER: CGFloat = 0.2;
/// How much of the bottom fades: little, since the wallpaper sinks toward
/// it and glows there last.
const FEATHER_BOTTOM: CGFloat = 0.05;
/// The feather mask's size; small, since it is smooth when stretched.
const FEATHER_W: usize = 320;
const FEATHER_H: usize = 200;

/// Blur strengths of the two blurred copies, in pixels of the small copy
/// `screen_images` keeps (`SMALL_SIDE` long).
const BLURS: [f32; 2] = [3.0, 9.0];

struct LidWindow {
    window: Retained<NSWindow>,
    /// Holds the wallpaper; sinks toward its bottom edge.
    sinking: Retained<CALayer>,
    /// Softens the edges of `sinking` more the further the lid closes.
    feather: Retained<CALayer>,
    /// The wallpaper, then two blurred copies over it that fade in as the
    /// lid closes: crossfading is smooth where animating a blur is not.
    wallpaper: Retained<CALayer>,
    soft: Retained<CALayer>,
    softer: Retained<CALayer>,
    /// Comes down from the top as the lid closes, over the menu bar too.
    curtain_window: Retained<NSWindow>,
    curtain: Retained<CAGradientLayer>,
    /// Darkens the edges of the screen.
    vignette: Retained<CAGradientLayer>,
    shade: Retained<CALayer>,
    /// The wallpaper the layers show.
    showing: Option<PathBuf>,
    visible: bool,
}

#[derive(Default)]
struct Lid {
    /// On the built-in screen, while the lid animation is on.
    window: Option<LidWindow>,
    /// The sensor's progress, `None` while the effect is hidden.
    sensor: Option<f64>,
    /// A previewed progress in percent; the sensor is ignored while set.
    preview: Option<u16>,
}

impl Lid {
    /// The progress to show, `None` for none.
    fn wanted(&self) -> Option<f64> {
        match self.preview {
            Some(percent) => (percent > 0).then(|| f64::from(percent.min(100)) / 100.0),
            None => self.sensor,
        }
    }
}

thread_local! {
    static LID: RefCell<Lid> = RefCell::default();
}

/// Builds the lid windows when the animation is on, or removes them.
pub fn rebuild(enabled: bool, mtm: MainThreadMarker) {
    LID.with_borrow_mut(|lid| {
        if let Some(old) = lid.window.take() {
            old.window.close();
            old.curtain_window.close();
        }
        if enabled {
            lid.window = layers::builtin_screen(mtm).and_then(|screen| lid_window(&screen, mtm));
        } else {
            lid.sensor = None;
        }
    });
    wallpaper_ready(mtm);
}

/// Shows the effect at `percent` regardless of the sensor, or follows the
/// sensor again with `None`.
pub fn preview(percent: Option<u16>, mtm: MainThreadMarker) {
    LID.with_borrow_mut(|lid| lid.preview = percent);
    show(mtm);
}

/// The sensor's progress, 0 open to 1 shut, or `None` to hide the effect;
/// not shown while previewing.
pub fn progress(t: Option<f64>, mtm: MainThreadMarker) {
    LID.with_borrow_mut(|lid| lid.sensor = t);
    show(mtm);
}

fn lid_window(screen: &NSScreen, mtm: MainThreadMarker) -> Option<LidWindow> {
    let frame = screen.frame();
    let bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
    let black = NSColor::blackColor().CGColor();
    let clear = NSColor::clearColor().CGColor();

    let window = layers::overlay_window(frame, Layer::Wallpaper, mtm);
    let root = layers::root_layer(&window)?;
    let feather_mask = feather_image()?;
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    root.setBackgroundColor(Some(&black));
    let sinking = CALayer::new();
    sinking.setAnchorPoint(CGPoint::new(0.5, 0.0));
    sinking.setBounds(bounds);
    sinking.setPosition(CGPoint::new(bounds.size.width / 2.0, 0.0));
    let feather = CALayer::new();
    feather.setFrame(feather_frame(bounds, 0.0));
    // SAFETY: a CGImage is valid layer contents, and any layer is a valid
    unsafe {
        feather.setContents(Some(layers::cf_object(&feather_mask)));
        sinking.setMask(Some(&feather));
    }
    let image_layer = |opacity: f32| {
        let layer = CALayer::new();
        layer.setFrame(bounds);
        layer.setContentsScale(screen.backingScaleFactor());
        layer.setOpacity(opacity);
        sinking.addSublayer(&layer);
        layer
    };
    let wallpaper = image_layer(1.0);
    let soft = image_layer(0.0);
    let softer = image_layer(0.0);
    let vignette = CAGradientLayer::new();
    vignette.setFrame(bounds);
    // SAFETY: the type is a valid constant.
    vignette.setType(unsafe { kCAGradientLayerRadial });
    vignette.setStartPoint(CGPoint::new(0.5, 0.35));
    vignette.setEndPoint(CGPoint::new(1.15, 1.15));
    layers::set_colors(&vignette, &[&clear, &black]);
    vignette.setOpacity(0.0);
    let shade = CALayer::new();
    shade.setFrame(bounds);
    shade.setBackgroundColor(Some(&black));
    shade.setOpacity(0.0);
    root.addSublayer(&sinking);
    root.addSublayer(&vignette);
    root.addSublayer(&shade);

    let curtain_window = layers::overlay_window(frame, Layer::Curtain, mtm);
    let curtain = CAGradientLayer::new();
    curtain.setFrame(bounds);
    curtain.setStartPoint(CGPoint::new(0.5, 0.0));
    curtain.setEndPoint(CGPoint::new(0.5, 1.0));
    layers::set_colors(&curtain, &[&clear, &black]);
    curtain.setLocations(Some(&layers::locations(&[1.0, 1.0])));
    layers::root_layer(&curtain_window)?.addSublayer(&curtain);
    CATransaction::commit();

    Some(LidWindow {
        window,
        sinking,
        feather,
        wallpaper,
        soft,
        softer,
        curtain_window,
        curtain,
        vignette,
        shade,
        showing: None,
        visible: false,
    })
}

/// Brings the windows in line with the wanted progress.
fn show(mtm: MainThreadMarker) {
    let waiting = LID.with_borrow(|lid| {
        lid.wanted().is_some() && lid.window.as_ref().is_some_and(|w| w.showing.is_none())
    });
    if waiting {
        screen_images::refresh(mtm);
    }
    LID.with_borrow_mut(|lid| {
        let wanted = lid.wanted();
        if let Some(window) = lid.window.as_mut() {
            window.show(wanted);
        }
    });
}

impl LidWindow {
    /// Shows the effect at progress `t`, 0 open to 1 shut, or hides it.
    /// The layers are set before the windows come in, so their first frame
    /// is already right.
    fn show(&mut self, t: Option<f64>) {
        let Some(t) = t.filter(|_| self.showing.is_some()) else {
            if self.visible {
                self.window.orderOut(None);
                self.curtain_window.orderOut(None);
                self.visible = false;
            }
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let (soften, sink) = stages(t);
        let tilt = CATransform3D::new_rotation(-sink * 10.0_f64.to_radians(), 1.0, 0.0, 0.0);
        let shrink = 1.0 - 0.14 * sink;
        self.sinking.setTransform(
            tilt.scale(shrink, shrink, 1.0)
                .concat(layers::perspective(900.0)),
        );
        self.feather
            .setFrame(feather_frame(self.sinking.bounds(), soften));
        let edge = 1.5 - 1.25 * t;
        self.curtain
            .setLocations(Some(&layers::locations(&[edge - 0.5, edge])));
        #[expect(clippy::cast_possible_truncation)]
        {
            self.vignette.setOpacity((t * 0.7) as f32);
            self.shade.setOpacity((t * 0.25) as f32);
            self.soft.setOpacity(ease(t / 0.35) as f32);
            self.softer.setOpacity(ease((t - 0.3) / 0.5) as f32);
        }
        CATransaction::commit();
        if !self.visible {
            self.window.orderFrontRegardless();
            self.curtain_window.orderFrontRegardless();
            self.visible = true;
        }
    }
}

/// How far the edges have softened and the wallpaper has sunk at progress
/// `t`: softening takes the first fifth, sinking the rest.
fn stages(t: f64) -> (f64, f64) {
    const SOFTEN: f64 = 0.2;
    (ease(t / SOFTEN), ease((t - SOFTEN) / (1.0 - SOFTEN)))
}

/// Smoothstep on `x` clamped to 0..=1.
fn ease(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A mask that is opaque in the middle and fades to clear over the outer
/// `FEATHER` of the top and sides, `FEATHER_BOTTOM` at the bottom.
fn feather_image() -> Option<CFRetained<CGImage>> {
    imageio::image_from_pixels(
        &mut feather_pixels(),
        Bitmap {
            width: FEATHER_W,
            height: FEATHER_H,
            bytes_per_row: FEATHER_W,
            color_space: None,
            info: CGImageAlphaInfo::Only.0,
        },
    )
}

/// The mask's alpha, rows top to bottom.
fn feather_pixels() -> Vec<u8> {
    const W: usize = FEATHER_W;
    const H: usize = FEATHER_H;
    #[expect(clippy::cast_precision_loss)]
    let ramp =
        |from_edge: usize, n: usize, width: f64| ease((from_edge as f64 + 0.5) / n as f64 / width);
    let mut pixels = vec![0u8; W * H];
    for (y, row) in pixels.as_chunks_mut::<W>().0.iter_mut().enumerate() {
        let vertical = ramp(y, H, FEATHER).min(ramp(H - 1 - y, H, FEATHER_BOTTOM));
        for (x, px) in row.iter_mut().enumerate() {
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                *px = (ramp(x.min(W - 1 - x), W, FEATHER) * vertical * 255.0).round() as u8;
            }
        }
    }
    pixels
}

/// Where the feather mask goes as the edges soften (`t` from 0 to 1): at 0
/// its fading edges lie outside `bounds`, at 1 they end on them.
fn feather_frame(bounds: CGRect, t: CGFloat) -> CGRect {
    let outside = 1.0 / (1.0 - 2.0 * FEATHER) + 0.02;
    let k = outside + (1.0 - outside) * t;
    let (w, h) = (bounds.size.width * k, bounds.size.height * k);
    CGRect::new(
        CGPoint::new(
            (bounds.size.width - w) / 2.0,
            (bounds.size.height - h) / 2.0,
        ),
        CGSize::new(w, h),
    )
}

/// Shows the built-in screen's wallpaper in the lid layers once
/// `screen_images` has it decoded, with its blurred copies.
pub fn wallpaper_ready(mtm: MainThreadMarker) {
    let Some(screen) = layers::builtin_screen(mtm) else {
        return;
    };
    let needed = LID.with_borrow(|lid| lid.window.as_ref().map(|w| w.showing.clone()));
    let Some(showing) = needed else {
        return;
    };
    let ready = screen_images::with(&screen, |shown| {
        (showing.as_ref() != Some(&shown.path))
            .then(|| {
                Some((
                    shown.path.clone(),
                    shown.image.clone(),
                    shown.blurred.clone()?,
                ))
            })
            .flatten()
    })
    .flatten();
    let Some((path, sharp, [soft, softer])) = ready else {
        return;
    };
    let placement = match Placement::of(&NSWorkspace::sharedWorkspace(), &screen, &path) {
        Ok(placement) => placement,
        Err(e) => {
            tracing::warn!("lid animation: {e:#}");
            return;
        }
    };
    LID.with_borrow_mut(|lid| {
        let wanted = lid.wanted();
        let Some(lid) = lid.window.as_mut() else {
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for (layer, image) in [
            (&lid.wallpaper, &sharp),
            (&lid.soft, &soft),
            (&lid.softer, &softer),
        ] {
            // SAFETY: an IOSurface is valid layer contents.
            unsafe { layer.setContents(Some(layers::cf_object(image))) };
            placement.apply(layer);
        }
        CATransaction::commit();
        lid.showing = Some(path);
        lid.show(wanted);
    });
}

/// The built-in screen's wallpaper is now `path`: forgets the picture of
/// another one, so the lid never shows a previous wallpaper while the new
/// one is decoded.
pub fn wallpaper_changed(path: &Path) {
    LID.with_borrow_mut(|lid| {
        if let Some(lid) = lid.window.as_mut()
            && lid.showing.as_deref() != Some(path)
        {
            lid.showing = None;
            lid.show(None);
        }
    });
}

/// The two blurred copies of the wallpaper, from a small copy of it. Run
/// off the main thread, as the wallpaper is decoded (`screen_images`).
pub fn blurred(small: &RgbaImage) -> [LayerPixels; 2] {
    BLURS.map(|sigma| LayerPixels::from_rgba(&image::imageops::blur(small, sigma)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_soften_before_the_wallpaper_moves() {
        assert_eq!(stages(0.0), (0.0, 0.0));
        let (soften, sink) = stages(0.2);
        assert!((soften - 1.0).abs() < f64::EPSILON && sink.abs() < f64::EPSILON);
        let (soften, sink) = stages(0.6);
        assert!((soften - 1.0).abs() < f64::EPSILON && sink > 0.0 && sink < 1.0);
        assert_eq!(stages(1.0), (1.0, 1.0));
    }

    #[test]
    fn feather_starts_outside_the_screen_and_moves_in() {
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1000.0, 600.0));
        let open = feather_frame(bounds, 0.0);
        let inset = open.size.width * FEATHER;
        assert!(open.origin.x + inset < 0.0, "fully opaque over the screen");
        let shut = feather_frame(bounds, 1.0);
        assert!((shut.size.width - 1000.0).abs() < 1e-9);
        assert!(feather_image().is_some());
    }

    #[test]
    fn feather_fades_the_bottom_least() {
        let pixels = feather_pixels();
        let at = |x: usize, y: usize| pixels[y * FEATHER_W + x];
        let middle = FEATHER_W / 2;
        assert_eq!(at(middle, FEATHER_H / 2), 255, "opaque in the middle");
        assert_eq!(at(middle, 0), 0, "clear at the top edge");
        assert_eq!(at(0, FEATHER_H / 2), 0, "clear at the side edges");
        assert_eq!(at(FEATHER_W - 1, FEATHER_H / 2), 0);
        assert_eq!(at(middle, FEATHER_H - 1 - 12), 255);
        assert!(at(middle, 12) < 128);
    }

    #[test]
    fn blurs_keep_the_small_copy_size() {
        let small = RgbaImage::from_pixel(48, 30, image::Rgba([200, 30, 60, 255]));
        let [soft, softer] = blurred(&small);
        for blur in [soft, softer] {
            let surface = blur.into_surface().expect("a surface");
            assert_eq!((surface.width(), surface.height()), (48, 30));
        }
    }
}
