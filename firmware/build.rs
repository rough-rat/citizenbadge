use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn main() {
    // linker check: at least 4 KB of RAM left for the stack, see stack-check.x
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rustc-link-search={}", dir.display());
    println!("cargo:rustc-link-arg-bins=-Tstack-check.x");
    println!("cargo:rerun-if-changed=stack-check.x");
    println!("cargo:rerun-if-changed=build.rs");

    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // the fake LLM's script
    let scripts = dir.join("fakellm/scripts");
    println!("cargo:rerun-if-changed={}", scripts.display());
    let script = fakellm::load::load(&scripts.join("roachgpt.toml")).unwrap_or_else(|e| panic!("fakellm script: {e}"));
    for warning in &script.warnings {
        println!("cargo:warning=fakellm script: {warning}");
    }
    fs::write(out.join("script.rs"), fakellm::codegen::rust_static("SCRIPT", &script.script)).unwrap();

    let assets = dir.join("../assets");
    let mut code = convert_animation(&assets.join("eye_confused.pxo"), "EYE_CONFUSED");
    code += &convert_animation(&assets.join("eye_music.pxo"), "EYE_MUSIC");
    code += &convert_animation(&assets.join("roughrat.pxo"), "ROUGHRAT");

    // every project in assets/random, whatever its name
    let random = assets.join("random");
    println!("cargo:rerun-if-changed={}", random.display()); // files added or removed
    let mut files: Vec<PathBuf> = fs::read_dir(&random)
        .unwrap_or_else(|e| panic!("{}: {e}", random.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "pxo"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "{}: no .pxo files", random.display());
    let mut list = String::new();
    for (i, file) in files.iter().enumerate() {
        code += &convert_animation(file, &format!("RANDOM_{i}"));
        let name = file.file_stem().unwrap().to_str().unwrap();
        writeln!(list, "    ({name:?}, &RANDOM_{i}),").unwrap();
    }
    writeln!(code, "/// File name and animation.\nstatic MOODS: [(&str, Animation); {}] = [\n{list}];", files.len()).unwrap();
    fs::write(out.join("eyes.rs"), code).unwrap();
}

/// Display size, as in src/oled.rs (the generated code only compiles if they agree).
const W: usize = 60;
const H: usize = 32;

/// How long a frame with duration 1.0 in Pixelorama is shown. The project's FPS is not used.
const FRAME_MS: f64 = 250.0;

/// Pixelorama project -> `static NAME: [(u16, Frame); N]`: milliseconds and picture per frame.
///
/// A .pxo is a zip: `data.json`, and per frame and layer the raw RGBA pixels, cropped to the
/// drawn area. A pixel is lit where the visible layers together are at least half opaque,
/// whatever the colour. Only plain pixel layers are supported, anything else stops the build.
fn convert_animation(src: &Path, name: &str) -> String {
    println!("cargo:rerun-if-changed={}", src.display());
    let file = File::open(src).unwrap_or_else(|e| panic!("{}: {e}", src.display()));
    let mut zip = zip::ZipArchive::new(file).unwrap_or_else(|e| panic!("{}: {e}", src.display()));
    let project: Value = serde_json::from_slice(&read(&mut zip, "data.json")).unwrap();
    if project["pxo_version"] != 8 {
        println!("cargo:warning={}: pxo_version {}, only 8 was tested", src.display(), project["pxo_version"]);
    }
    assert!(project["size_x"] == W && project["size_y"] == H, "{}: must be {W} x {H}", src.display());

    let layers = project["layers"].as_array().unwrap();
    for layer in layers.iter().filter(|l| l["visible"] == true) {
        let plain = layer["type"] == 0
            && layer["parent"] == -1
            && layer["blend_mode"] == 0
            && layer["clipping_mask"] == false
            && layer["effects"].as_array().is_some_and(|e| e.is_empty());
        assert!(plain, "{}: layer {}: only plain pixel layers are supported (no groups, blend modes, \
            clipping masks or effects)", src.display(), layer["name"]);
    }

    let frames = project["frames"].as_array().unwrap();
    assert!(!frames.is_empty(), "{}: no frames", src.display());
    let mut code = format!("static {name}: [(u16, Frame); {}] = [\n", frames.len());
    for (f, frame) in frames.iter().enumerate() {
        let mut transparency = [[1.0f64; W]; H];
        for (l, layer) in layers.iter().enumerate().filter(|(_, l)| l["visible"] == true) {
            let cel = &frame["cels"][l];
            let opacity = layer["opacity"].as_f64().unwrap() * cel["opacity"].as_f64().unwrap();
            let (w, h) = vector2i(&cel["image_size"]);
            let (x0, y0) = vector2i(&cel["offset"]);
            let rgba = read(&mut zip, &format!("image_data/frames/{}/layer_{}", f + 1, l + 1));
            assert_eq!(rgba.len() as i32, w * h * 4, "{}: frame {} layer {}: size", src.display(), f + 1, l + 1);
            for (i, pixel) in rgba.chunks(4).enumerate() {
                let (x, y) = (x0 + i as i32 % w, y0 + i as i32 / w);
                if (0..W as i32).contains(&x) && (0..H as i32).contains(&y) {
                    transparency[y as usize][x as usize] *= 1.0 - opacity * pixel[3] as f64 / 255.0;
                }
            }
        }
        // the SSD1315 page layout: byte `page * W + x`, bit `y % 8`
        let mut bits = [0u8; W * H / 8];
        for y in 0..H {
            for x in 0..W {
                if transparency[y][x] < 0.5 {
                    bits[y / 8 * W + x] |= 1 << (y % 8);
                }
            }
        }
        let ms = (frame["duration"].as_f64().unwrap() * FRAME_MS).round();
        assert!((1.0..=65535.0).contains(&ms), "{}: frame {}: {ms} ms, must be 1..=65535", src.display(), f + 1);
        writeln!(code, "    ({ms}, Frame({bits:?})),").unwrap();
    }
    code + "];\n"
}

fn read(zip: &mut zip::ZipArchive<File>, name: &str) -> Vec<u8> {
    let mut data = Vec::new();
    zip.by_name(name).unwrap_or_else(|e| panic!("{name}: {e}")).read_to_end(&mut data).unwrap();
    data
}

/// Godot vector as text: `Vector2i(49, 28)` or `(5, 1)`.
fn vector2i(v: &Value) -> (i32, i32) {
    let s = v.as_str().unwrap();
    let (x, y) = s[s.find('(').unwrap() + 1..].trim_end_matches(')').split_once(',').unwrap();
    (x.trim().parse().unwrap(), y.trim().parse().unwrap())
}
