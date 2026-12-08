//! Embeds the app icon into the .exe (Explorer, Start menu, Alt+Tab): writes a Win32 `.res` file
//! with the icon in several sizes and hands it to the linker. No resource compiler needed.

use std::io::Cursor;
use std::path::PathBuf;

const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// One resource entry: header with numeric type and name, then the data, DWORD-aligned.
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    push_u32(out, data.len() as u32);
    push_u32(out, 32); // header size
    push_u16(out, 0xFFFF);
    push_u16(out, kind);
    push_u16(out, 0xFFFF);
    push_u16(out, id);
    push_u32(out, 0); // data version
    push_u16(out, flags);
    push_u16(out, 0x0409); // language: en-US
    push_u32(out, 0); // version
    push_u32(out, 0); // characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// Cross-building from Linux/WSL: the Windows SDK and CRT libraries unpacked by
/// `xwin splat --output <dir>` (`$XWIN_DIR`, else `~/.xwin`). Not needed on Windows with MSVC.
fn link_xwin_libraries() {
    println!("cargo:rerun-if-env-changed=XWIN_DIR");
    if cfg!(windows) {
        return;
    }
    let dir = std::env::var_os("XWIN_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".xwin")));
    let Some(dir) = dir.filter(|d| d.is_dir()) else {
        println!("cargo:warning=Windows SDK libraries not found: run `xwin --accept-license splat --output ~/.xwin` or set XWIN_DIR");
        return;
    };
    for sub in ["crt/lib/x86_64", "sdk/lib/um/x86_64", "sdk/lib/ucrt/x86_64"] {
        println!("cargo:rustc-link-search=native={}", dir.join(sub).display());
    }
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app-icon.png");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    link_xwin_libraries();
    let source = image::open("assets/app-icon.png").expect("assets/app-icon.png").to_rgba8();
    let mut images = Vec::new();
    for size in SIZES {
        let scaled = image::imageops::resize(&source, size, size, image::imageops::FilterType::Lanczos3);
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(scaled)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("png");
        images.push((size, png));
    }

    let mut res = Vec::new();
    resource(&mut res, 0, 0, 0, &[]); // the empty entry every .res starts with
    for (i, (_, png)) in images.iter().enumerate() {
        resource(&mut res, 3, (i + 1) as u16, 0x1010, png); // RT_ICON
    }
    let mut group = Vec::new();
    push_u16(&mut group, 0);
    push_u16(&mut group, 1);
    push_u16(&mut group, images.len() as u16);
    for (i, (size, png)) in images.iter().enumerate() {
        let side = if *size >= 256 { 0 } else { *size as u8 };
        group.push(side);
        group.push(side);
        group.push(0);
        group.push(0);
        push_u16(&mut group, 1);
        push_u16(&mut group, 32);
        push_u32(&mut group, png.len() as u32);
        push_u16(&mut group, (i + 1) as u16);
    }
    resource(&mut res, 14, 1, 0x1030, &group); // RT_GROUP_ICON

    let path = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("devpulse.res");
    std::fs::write(&path, res).expect("write .res");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
