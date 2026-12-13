use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=app.manifest");
        println!("cargo:rerun-if-changed=build.rs");

        // 1. Embed the PerMonitorV2 DPI-aware manifest directly via MSVC linker.
        let manifest_path =
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
                .join("app.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest_path.display()
        );

        // 2. Generate Stow's multi-resolution Windows .ico and VersionInfo resource
        //    so stow.exe displays a crisp native icon and file properties in Explorer.
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let ico_path = out_dir.join("stow.ico");
        let rc_path = out_dir.join("stow.rc");
        let res_path = out_dir.join("stow.res");

        let ico_bytes = build_multi_res_ico(&[16, 32, 48, 64, 128]);
        std::fs::write(&ico_path, ico_bytes).expect("write stow.ico");

        let pkg_ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
        let (maj, min, pat) = parse_semver(&pkg_ver);
        let rc_contents = format!(
            concat!(
                "1 ICON \"stow.ico\"\n",
                "\n",
                "1 VERSIONINFO\n",
                "FILEVERSION {maj},{min},{pat},0\n",
                "PRODUCTVERSION {maj},{min},{pat},0\n",
                "FILEFLAGSMASK 0x3fL\n",
                "FILEFLAGS 0x0L\n",
                "FILEOS 0x40004L\n",
                "FILETYPE 0x1L\n",
                "FILESUBTYPE 0x0L\n",
                "BEGIN\n",
                "  BLOCK \"StringFileInfo\"\n",
                "  BEGIN\n",
                "    BLOCK \"040904B0\"\n",
                "    BEGIN\n",
                "      VALUE \"CompanyName\", \"Stow Contributors\"\n",
                "      VALUE \"FileDescription\", \"Stow - Native Floating Drag-and-Drop Shelf\"\n",
                "      VALUE \"FileVersion\", \"{pkg_ver}.0\"\n",
                "      VALUE \"InternalName\", \"stow\"\n",
                "      VALUE \"LegalCopyright\", \"MIT License - Stow Contributors\"\n",
                "      VALUE \"OriginalFilename\", \"stow.exe\"\n",
                "      VALUE \"ProductName\", \"Stow\"\n",
                "      VALUE \"ProductVersion\", \"{pkg_ver}\"\n",
                "    END\n",
                "  END\n",
                "  BLOCK \"VarFileInfo\"\n",
                "  BEGIN\n",
                "    VALUE \"Translation\", 0x0409, 1200\n",
                "  END\n",
                "END\n"
            ),
            maj = maj,
            min = min,
            pat = pat,
            pkg_ver = pkg_ver
        );
        std::fs::write(&rc_path, rc_contents).expect("write stow.rc");

        if let Some(rc_exe) = find_rc_exe() {
            let status = Command::new(&rc_exe)
                .current_dir(&out_dir)
                .arg("/nologo")
                .arg("/fo")
                .arg(&res_path)
                .arg(&rc_path)
                .status();
            match status {
                Ok(s) if s.success() => {
                    println!("cargo:rustc-link-arg-bins={}", res_path.display());
                }
                Ok(s) => {
                    println!("cargo:warning=rc.exe exited with status {s}; skipping icon resource");
                }
                Err(e) => {
                    println!("cargo:warning=Failed to invoke rc.exe ({e}); skipping icon resource");
                }
            }
        } else {
            println!("cargo:warning=Windows SDK rc.exe not found; skipping icon resource");
        }
    }
}

#[cfg(target_os = "windows")]
fn parse_semver(ver: &str) -> (u32, u32, u32) {
    let mut parts = ver.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(1),
        parts.next().unwrap_or(0),
    )
}

#[cfg(target_os = "windows")]
fn find_rc_exe() -> Option<PathBuf> {
    // 1. Check PATH first.
    if Command::new("rc.exe")
        .arg("/?")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
    {
        return Some(PathBuf::from("rc.exe"));
    }

    // 2. Scan standard Windows Kits 10 SDK bin directory (newest version first),
    //    using the host architecture so cross-compilation (e.g. x64 -> arm64) still executes rc.exe.
    let host_arches: &[&str] = if cfg!(target_arch = "aarch64") {
        &["arm64", "x64", "x86"]
    } else if cfg!(target_arch = "x86") {
        &["x86", "x64"]
    } else {
        &["x64", "x86"]
    };

    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(kits_bin) {
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        versions.sort();
        for ver_dir in versions.into_iter().rev() {
            for arch in host_arches {
                let candidate = ver_dir.join(arch).join("rc.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

/// Builds a multi-resolution 32-bit ARGB Windows `.ico` binary completely in pure Rust.
#[cfg(target_os = "windows")]
fn build_multi_res_ico(sizes: &[u32]) -> Vec<u8> {
    let count = sizes.len();
    let header_bytes = 6 + count * 16;

    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(count);
    for &size in sizes {
        images.push((size, build_ico_dib(size)));
    }

    let total_size: usize = header_bytes + images.iter().map(|(_, b)| b.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_size);

    // ICONDIR (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    out.extend_from_slice(&(count as u16).to_le_bytes());

    // ICONDIRENTRY table
    let mut offset = header_bytes as u32;
    for (size, data) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim); // width
        out.push(dim); // height
        out.push(0); // color count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bit count
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }

    for (_, data) in images {
        out.extend_from_slice(&data);
    }
    out
}

/// Renders one `size x size` 32bpp ARGB ICO DIB entry (BITMAPINFOHEADER + bottom-up BGRA + AND mask).
#[cfg(target_os = "windows")]
fn build_ico_dib(size: u32) -> Vec<u8> {
    let s = size as usize;
    let xor_bytes = s * s * 4;
    let mask_row_stride = s.div_ceil(32) * 4;
    let and_bytes = mask_row_stride * s;

    let mut buf = Vec::with_capacity(40 + xor_bytes + and_bytes);

    // BITMAPINFOHEADER (40 bytes; biHeight = 2 * size for ICO XOR+AND)
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(size as i32).to_le_bytes());
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bpp
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&(xor_bytes as u32).to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA pixel data rendered with smooth SDF antialiasing.
    let fsize = size as f32;
    let inv = 1.0 / fsize;
    let aa = 1.15 * inv;

    for y_rev in (0..s).rev() {
        let v = (y_rev as f32 + 0.5) * inv; // 0.0 (top) .. 1.0 (bottom)
        for x in 0..s {
            let u = (x as f32 + 0.5) * inv; // 0.0 (left) .. 1.0 (right)

            // Outer rounded squircle container
            let d_outer = sd_rounded_box(u - 0.5, v - 0.5, 0.43, 0.43, 0.21);
            let outer_cov = smoothstep(aa, -aa, d_outer);
            if outer_cov <= 0.001 {
                buf.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            // Deep obsidian vertical gradient background
            let mut r = lerp(28.0, 14.0, v);
            let mut g = lerp(31.0, 16.0, v);
            let mut b = lerp(42.0, 22.0, v);

            // Subtle radial overhead glow inside tile
            let glow_d = ((u - 0.5).powi(2) + (v - 0.18).powi(2)).sqrt();
            let glow = (1.0 - (glow_d / 0.65).min(1.0)).powi(2) * 0.22;
            r = lerp(r, 96.0, glow);
            g = lerp(g, 165.0, glow);
            b = lerp(b, 250.0, glow);

            // Crisp hairline glass border
            let border_band = smoothstep(0.036, 0.018, -d_outer) * smoothstep(0.0, 0.008, -d_outer);
            let border_strength = lerp(0.32, 0.14, v) * border_band;
            r = lerp(r, 255.0, border_strength);
            g = lerp(g, 255.0, border_strength);
            b = lerp(b, 255.0, border_strength);

            // Top recessed card
            let d_top = sd_rounded_box(u - 0.5, v - 0.30, 0.19, 0.055, 0.032);
            let c_top = smoothstep(aa, -aa, d_top);
            r = lerp(r, 148.0, c_top * 0.82);
            g = lerp(g, 163.0, c_top * 0.82);
            b = lerp(b, 184.0, c_top * 0.82);

            // Middle frosted card
            let d_mid = sd_rounded_box(u - 0.5, v - 0.48, 0.25, 0.068, 0.036);
            let c_mid = smoothstep(aa, -aa, d_mid);
            r = lerp(r, 241.0, c_mid * 0.94);
            g = lerp(g, 245.0, c_mid * 0.94);
            b = lerp(b, 249.0, c_mid * 0.94);

            // Luminous sky-blue accent shelf bar
            let d_bar = sd_rounded_box(u - 0.5, v - 0.69, 0.30, 0.065, 0.036);
            let c_bar = smoothstep(aa, -aa, d_bar);
            let bar_r = lerp(59.0, 125.0, u);
            let bar_g = lerp(130.0, 211.0, u);
            let bar_b = lerp(246.0, 252.0, u);
            r = lerp(r, bar_r, c_bar);
            g = lerp(g, bar_g, c_bar);
            b = lerp(b, bar_b, c_bar);

            let alpha = (outer_cov * 255.0).round().clamp(0.0, 255.0) as u8;
            buf.push(b.round().clamp(0.0, 255.0) as u8);
            buf.push(g.round().clamp(0.0, 255.0) as u8);
            buf.push(r.round().clamp(0.0, 255.0) as u8);
            buf.push(alpha);
        }
    }

    // All-zero AND mask (32-bit alpha channel controls full transparency)
    buf.resize(40 + xor_bytes + and_bytes, 0);
    buf
}

#[cfg(target_os = "windows")]
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - (bx - r);
    let qy = py.abs() - (by - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[cfg(target_os = "windows")]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(target_os = "windows")]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
