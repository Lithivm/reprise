use std::sync::{Arc, LazyLock};

use gpui::{Image, ImageFormat, Img, img, prelude::*, px};
use reprise_runtime::sources::Source;

macro_rules! asset {
    ($name:literal, $format:ident) => {
        LazyLock::new(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::$format,
                include_bytes!(concat!("../../../assets/branding/", $name)).to_vec(),
            ))
        })
    };
}

static REPRISE: LazyLock<Arc<Image>> = asset!("reprise-icon-68.png", Png);
static APPLE: LazyLock<Arc<Image>> = asset!("providers/apple-music.png", Png);
static QOBUZ: LazyLock<Arc<Image>> = asset!("providers/qobuz.png", Png);
static NETEASE: LazyLock<Arc<Image>> = asset!("providers/netease.png", Png);
static APPLE_SMALL: LazyLock<Arc<Image>> = asset!("providers/small/apple-music.png", Png);
static QOBUZ_SMALL: LazyLock<Arc<Image>> = asset!("providers/small/qobuz.png", Png);
static NETEASE_SMALL: LazyLock<Arc<Image>> = asset!("providers/small/netease.png", Png);
/// ASIO 官方兼容 logo（原样引用，未修改；商标归 Steinberg Media Technologies GmbH）。
static ASIO_LOGO: LazyLock<Arc<Image>> = asset!("asio-logo.png", Png);

pub fn reprise(edge: f32) -> Img {
    img(Arc::clone(&REPRISE)).size(px(edge)).flex_shrink_0()
}

pub fn provider(source: Source, edge: f32) -> Img {
    let image = match source {
        Source::Apple => &APPLE,
        Source::Qobuz => &QOBUZ,
        Source::Netease => &NETEASE,
    };
    img(Arc::clone(image))
        .size(px(edge))
        .rounded_md()
        .flex_shrink_0()
}

pub fn provider_small(source: Source, edge: f32) -> Img {
    let image = match source {
        Source::Apple => &APPLE_SMALL,
        Source::Qobuz => &QOBUZ_SMALL,
        Source::Netease => &NETEASE_SMALL,
    };
    img(Arc::clone(image))
        .size(px(edge))
        .rounded_md()
        .flex_shrink_0()
}

pub fn asio_logo(height: f32) -> Img {
    img(Arc::clone(&ASIO_LOGO))
        .h(px(height))
        .w_auto()
        .flex_shrink_0()
}
