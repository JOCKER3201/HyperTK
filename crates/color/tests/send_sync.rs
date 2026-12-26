//! HyperTK, no upstream counterpart: the auto traits of the public types
//! (`docs/api/hypertk-color.md` section 1: everything is `Send + Sync` except
//! `TemperatureCache`, which is `Send`).

use hypertk_color::dynamiccolor::{
    ColorSpec2021, ColorSpec2025, ColorSpec2026, ContrastCurve, DynamicColor, FromPaletteOptions,
    SchemeFn, ToneDeltaPair,
};
use hypertk_color::palettes::{CorePalette, KeyColor};
use hypertk_color::quantize::{LabPointProvider, WsmeansOptions};
use hypertk_color::temperature::TemperatureCache;
use hypertk_color::{
    Cam16, DynamicScheme, DynamicSchemeOptions, Hct, MaterialDynamicColors, TonalPalette,
    ViewingConditions,
};

fn send_sync<T: Send + Sync>() {}
fn send<T: Send>() {}

#[test]
fn public_types_are_send_and_sync() {
    send_sync::<Hct>();
    send_sync::<Cam16>();
    send_sync::<ViewingConditions>();
    send_sync::<TonalPalette>();
    send_sync::<KeyColor>();
    send_sync::<CorePalette>();
    send_sync::<LabPointProvider>();
    send_sync::<WsmeansOptions>();
    send_sync::<ContrastCurve>();
    send_sync::<ToneDeltaPair>();
    send_sync::<DynamicColor>();
    send_sync::<FromPaletteOptions>();
    send_sync::<SchemeFn<f64>>();
    send_sync::<DynamicScheme>();
    send_sync::<DynamicSchemeOptions>();
    send_sync::<MaterialDynamicColors>();
    send_sync::<ColorSpec2021>();
    send_sync::<ColorSpec2025>();
    send_sync::<ColorSpec2026>();
    send::<TemperatureCache>();
}
