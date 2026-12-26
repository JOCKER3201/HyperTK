//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/temperature/temperature_cache_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

mod common;

use common::close_to;
use hypertk_color::Hct;
use hypertk_color::temperature::TemperatureCache;

#[test]
fn temperature_cache_computes_raw_temperatures_correctly() {
    let blue_temp = TemperatureCache::raw_temperature(&Hct::from_int(0xff0000ff));
    close_to(blue_temp, -1.393, 3.0);

    let red_temp = TemperatureCache::raw_temperature(&Hct::from_int(0xffff0000));
    close_to(red_temp, 2.351, 3.0);

    let green_temp = TemperatureCache::raw_temperature(&Hct::from_int(0xff00ff00));
    close_to(green_temp, -0.267, 3.0);

    let white_temp = TemperatureCache::raw_temperature(&Hct::from_int(0xffffffff));
    close_to(white_temp, -0.5, 3.0);

    let black_temp = TemperatureCache::raw_temperature(&Hct::from_int(0xff000000));
    close_to(black_temp, -0.5, 3.0);
}

#[test]
fn temperature_cache_relative_temperature() {
    let blue_temp = TemperatureCache::new(Hct::from_int(0xff0000ff)).input_relative_temperature();
    close_to(blue_temp, 0.0, 3.0);

    let red_temp = TemperatureCache::new(Hct::from_int(0xffff0000)).input_relative_temperature();
    close_to(red_temp, 1.0, 3.0);

    let green_temp = TemperatureCache::new(Hct::from_int(0xff00ff00)).input_relative_temperature();
    close_to(green_temp, 0.467, 3.0);

    let white_temp = TemperatureCache::new(Hct::from_int(0xffffffff)).input_relative_temperature();
    close_to(white_temp, 0.5, 3.0);

    let black_temp = TemperatureCache::new(Hct::from_int(0xff000000)).input_relative_temperature();
    close_to(black_temp, 0.5, 3.0);
}

#[test]
fn temperature_cache_complement() {
    let blue_complement = TemperatureCache::new(Hct::from_int(0xff0000ff))
        .complement()
        .to_int();
    assert_eq!(blue_complement, 0xff9d0002);

    let red_complement = TemperatureCache::new(Hct::from_int(0xffff0000))
        .complement()
        .to_int();
    assert_eq!(red_complement, 0xff007bfc);

    let green_complement = TemperatureCache::new(Hct::from_int(0xff00ff00))
        .complement()
        .to_int();
    assert_eq!(green_complement, 0xffffd2c9);

    let white_complement = TemperatureCache::new(Hct::from_int(0xffffffff))
        .complement()
        .to_int();
    assert_eq!(white_complement, 0xffffffff);

    let black_complement = TemperatureCache::new(Hct::from_int(0xff000000))
        .complement()
        .to_int();
    assert_eq!(black_complement, 0xff000000);
}

#[test]
fn temperature_cache_analogous() {
    let blue_analogous: Vec<u32> = TemperatureCache::new(Hct::from_int(0xff0000ff))
        .analogous(5, 12)
        .iter()
        .map(|e| e.to_int())
        .collect();
    assert_eq!(blue_analogous[0], 0xff00590c);
    assert_eq!(blue_analogous[1], 0xff00564e);
    assert_eq!(blue_analogous[2], 0xff0000ff);
    assert_eq!(blue_analogous[3], 0xff6700cc);
    assert_eq!(blue_analogous[4], 0xff81009f);

    let red_analogous: Vec<u32> = TemperatureCache::new(Hct::from_int(0xffff0000))
        .analogous(5, 12)
        .iter()
        .map(|e| e.to_int())
        .collect();
    assert_eq!(red_analogous[0], 0xfff60082);
    assert_eq!(red_analogous[1], 0xfffc004c);
    assert_eq!(red_analogous[2], 0xffff0000);
    assert_eq!(red_analogous[3], 0xffd95500);
    assert_eq!(red_analogous[4], 0xffaf7200);

    let green_analogous: Vec<u32> = TemperatureCache::new(Hct::from_int(0xff00ff00))
        .analogous(5, 12)
        .iter()
        .map(|e| e.to_int())
        .collect();
    assert_eq!(green_analogous[0], 0xffcee900);
    assert_eq!(green_analogous[1], 0xff92f500);
    assert_eq!(green_analogous[2], 0xff00ff00);
    assert_eq!(green_analogous[3], 0xff00fd6f);
    assert_eq!(green_analogous[4], 0xff00fab3);

    let black_analogous: Vec<u32> = TemperatureCache::new(Hct::from_int(0xff000000))
        .analogous(5, 12)
        .iter()
        .map(|e| e.to_int())
        .collect();
    assert_eq!(black_analogous[0], 0xff000000);
    assert_eq!(black_analogous[1], 0xff000000);
    assert_eq!(black_analogous[2], 0xff000000);
    assert_eq!(black_analogous[3], 0xff000000);
    assert_eq!(black_analogous[4], 0xff000000);

    let white_analogous: Vec<u32> = TemperatureCache::new(Hct::from_int(0xffffffff))
        .analogous(5, 12)
        .iter()
        .map(|e| e.to_int())
        .collect();
    assert_eq!(white_analogous[0], 0xffffffff);
    assert_eq!(white_analogous[1], 0xffffffff);
    assert_eq!(white_analogous[2], 0xffffffff);
    assert_eq!(white_analogous[3], 0xffffffff);
    assert_eq!(white_analogous[4], 0xffffffff);
}
