use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

/// Pure-Rust FIPS 180-4 SHA-256 (zero external build-dependencies, zero `unsafe`).
fn sha256_file_hex(path: &std::path::Path) -> Option<String> {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut file = File::open(path).ok()?;
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let compress = |state: &mut [u32; 8], block: &[u8; 64]| {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(hh);
    };

    let mut total_bytes: u64 = 0;
    let mut pending = Vec::with_capacity(64);
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(n as u64);
        let mut slice = &buf[..n];
        if !pending.is_empty() {
            let take = (64 - pending.len()).min(slice.len());
            pending.extend_from_slice(&slice[..take]);
            slice = &slice[take..];
            if pending.len() == 64 {
                let mut block = [0u8; 64];
                block.copy_from_slice(&pending);
                compress(&mut h, &block);
                pending.clear();
            }
        }
        while slice.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&slice[..64]);
            compress(&mut h, &block);
            slice = &slice[64..];
        }
        if !slice.is_empty() {
            pending.extend_from_slice(slice);
        }
    }

    pending.push(0x80);
    while pending.len() % 64 != 56 {
        pending.push(0);
    }
    let bit_len = total_bytes.wrapping_mul(8);
    pending.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in pending.chunks_exact(64) {
        let mut block = [0u8; 64];
        block.copy_from_slice(chunk);
        compress(&mut h, &block);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(hex, "{word:08x}");
    }
    Some(hex)
}

fn emit_bundled_spanner_sha256() {
    println!("cargo:rerun-if-changed=binaries");
    let target = std::env::var("TARGET").unwrap_or_default();
    let is_windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let ext = if is_windows { ".exe" } else { "" };

    let mut digest = String::new();
    if !target.is_empty() {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let sidecar = manifest_dir
            .join("binaries")
            .join(format!("cairn-plugin-spanner-{target}{ext}"));
        if let Ok(meta) = std::fs::symlink_metadata(&sidecar) {
            let is_reparse = {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                }
                #[cfg(not(windows))]
                {
                    false
                }
            };
            if !meta.file_type().is_symlink() && !is_reparse && meta.file_type().is_file() {
                println!("cargo:rerun-if-changed={}", sidecar.display());
                if let Some(hex) = sha256_file_hex(&sidecar) {
                    digest = hex;
                }
            }
        }
    }
    println!("cargo:rustc-env=CAIRN_BUNDLED_SPANNER_SHA256={digest}");
}

fn emit_windows_stack_size() {
    let is_windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let is_msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if is_windows && is_msvc {
        // Windows MSVC defaults the main thread stack to 1 MiB (vs 8 MiB on macOS/Linux).
        // Reserve 16 MiB (virtual address space only; pages commit on demand) so Tauri v2
        // IPC dispatch + WebView2 COM frames never trigger STATUS_STACK_OVERFLOW (0xc00000fd).
        println!("cargo:rustc-link-arg-bin=cairn-desktop=/STACK:16777216");
    }
}

fn main() {
    emit_windows_stack_size();
    emit_bundled_spanner_sha256();
    tauri_build::build();
}
