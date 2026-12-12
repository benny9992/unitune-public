//! Test-only, bounded software snapshots of egui's actual tessellated output.
//!
//! This is not a native/GPU screenshot. It preserves mesh positions, the current
//! font atlas, gamma-space color multiplication, premultiplied-alpha blending,
//! and rounded scissor rectangles. GPU dithering is deliberately omitted.
//! Only the built-in font/white-pixel atlas is supported: other textures and
//! paint callbacks fail explicitly. Capture immediately after the given frame,
//! using the same Context. Previously cleared texture deltas are fine because
//! the full current font atlas is read from Context, not reconstructed.

use eframe::egui::{self, Color32, ColorImage, TextureId, epaint};
use flate2::{Compression, write::ZlibEncoder};
use std::{fs::OpenOptions, io::Write, path::Path};

const MAX_PIXELS: usize = 4_194_304;
const MAX_ATLAS_PIXELS: usize = 16_777_216;
const MAX_TRIANGLES: usize = 500_000;
const MAX_PIXEL_VISITS: u64 = 250_000_000;

/// Write a new PNG without overwriting an existing evidence file.
/// `size` is physical pixels; output.pixels_per_point controls point conversion.
/// The caller must set its RawInput screen rectangle to this same viewport.
pub(crate) fn save_png(
    ctx: &egui::Context,
    output: &egui::FullOutput,
    size: [u32; 2],
    path: &Path,
) -> Result<(), String> {
    checked_size(size)?;
    let scale = output.pixels_per_point;
    if !scale.is_finite() || scale <= 0.0 || scale > 8.0 {
        return Err("Invalid snapshot pixel scale".into());
    }
    if output.shapes.len() > MAX_TRIANGLES {
        return Err("Snapshot shape limit exceeded".into());
    }
    let primitives = ctx.tessellate(output.shapes.clone(), scale);
    let atlas = ctx.fonts(|fonts| {
        let dimensions = fonts.font_image_size();
        if dimensions[0]
            .checked_mul(dimensions[1])
            .is_none_or(|n| n > MAX_ATLAS_PIXELS)
        {
            Err("Snapshot font atlas limit exceeded".to_owned())
        } else {
            Ok(fonts.image())
        }
    })?;
    let rgba = rasterize(&primitives, &atlas, size, scale)?;
    let png = encode_png(size, &rgba)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("Create snapshot {}: {error}", path.display()))?;
    file.write_all(&png)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("Write snapshot {}: {error}", path.display()))
}

fn checked_size(size: [u32; 2]) -> Result<usize, String> {
    let count = (size[0] as usize)
        .checked_mul(size[1] as usize)
        .ok_or("Snapshot dimensions overflow")?;
    if count == 0 || count > MAX_PIXELS || size.iter().any(|&n| n > 4096) {
        return Err("Snapshot dimensions exceed the bounded 4096 / 4M-pixel limit".into());
    }
    Ok(count)
}

fn rasterize(
    primitives: &[epaint::ClippedPrimitive],
    atlas: &ColorImage,
    size: [u32; 2],
    scale: f32,
) -> Result<Vec<[u8; 4]>, String> {
    let count = checked_size(size)?;
    if atlas.size.contains(&0)
        || atlas.size[0].checked_mul(atlas.size[1]) != Some(atlas.pixels.len())
        || atlas.pixels.len() > MAX_ATLAS_PIXELS
    {
        return Err("Invalid or oversized snapshot font atlas".into());
    }
    let mut rgba = vec![[0, 0, 0, 255]; count];
    let mut triangles = 0usize;
    let mut visits = 0u64;
    for item in primitives {
        let epaint::Primitive::Mesh(mesh) = &item.primitive else {
            return Err("Snapshot does not support paint callbacks".into());
        };
        if mesh.texture_id != TextureId::Managed(0) {
            return Err(format!(
                "Snapshot does not support texture {:?}",
                mesh.texture_id
            ));
        }
        triangles = triangles
            .checked_add(mesh.indices.len() / 3)
            .ok_or("Snapshot triangle count overflow")?;
        if triangles > MAX_TRIANGLES || !mesh.indices.len().is_multiple_of(3) || !mesh.is_valid() {
            return Err("Invalid or oversized snapshot mesh".into());
        }
        if mesh.vertices.iter().any(|v| {
            [v.pos.x, v.pos.y, v.uv.x, v.uv.y]
                .iter()
                .any(|n| !n.is_finite() || n.abs() > 1.0e7)
        }) {
            return Err("Non-finite or excessive snapshot coordinates".into());
        }
        let rect = item.clip_rect;
        if [rect.min.x, rect.min.y, rect.max.x, rect.max.y]
            .iter()
            .any(|n| n.is_nan())
        {
            return Err("NaN snapshot clip rectangle".into());
        }
        // Match egui_glow's rounded, screen-clamped physical scissor bounds.
        let clip = [
            (rect.min.x * scale).clamp(0.0, size[0] as f32).round() as u32,
            (rect.min.y * scale).clamp(0.0, size[1] as f32).round() as u32,
            (rect.max.x * scale).clamp(0.0, size[0] as f32).round() as u32,
            (rect.max.y * scale).clamp(0.0, size[1] as f32).round() as u32,
        ];
        for indices in mesh.triangles() {
            let mut vertices = indices.map(|i| mesh.vertices[i as usize]);
            let mut points =
                vertices.map(|v| [v.pos.x as f64 * scale as f64, v.pos.y as f64 * scale as f64]);
            let mut area = edge(points[0], points[1], points[2]);
            if area == 0.0 {
                continue;
            }
            if area < 0.0 {
                vertices.swap(1, 2);
                points.swap(1, 2);
                area = -area;
            }
            let bounds = [
                points
                    .iter()
                    .map(|p| p[0])
                    .fold(f64::INFINITY, f64::min)
                    .floor()
                    .max(clip[0] as f64) as u32,
                points
                    .iter()
                    .map(|p| p[1])
                    .fold(f64::INFINITY, f64::min)
                    .floor()
                    .max(clip[1] as f64) as u32,
                points
                    .iter()
                    .map(|p| p[0])
                    .fold(f64::NEG_INFINITY, f64::max)
                    .ceil()
                    .min(clip[2] as f64)
                    .max(0.0) as u32,
                points
                    .iter()
                    .map(|p| p[1])
                    .fold(f64::NEG_INFINITY, f64::max)
                    .ceil()
                    .min(clip[3] as f64)
                    .max(0.0) as u32,
            ];
            visits += u64::from(bounds[2].saturating_sub(bounds[0]))
                * u64::from(bounds[3].saturating_sub(bounds[1]));
            if visits > MAX_PIXEL_VISITS {
                return Err("Snapshot raster work limit exceeded".into());
            }
            let inclusive = [
                top_left(points[1], points[2]),
                top_left(points[2], points[0]),
                top_left(points[0], points[1]),
            ];
            let uniform_texture = (vertices[0].uv == vertices[1].uv
                && vertices[0].uv == vertices[2].uv)
                .then(|| sample(atlas, vertices[0].uv.x as f64, vertices[0].uv.y as f64));
            let uniform_color = (vertices[0].color == vertices[1].color
                && vertices[0].color == vertices[2].color)
                .then(|| vertices[0].color.to_array().map(f64::from));
            for y in bounds[1]..bounds[3] {
                for x in bounds[0]..bounds[2] {
                    let p = [x as f64 + 0.5, y as f64 + 0.5];
                    let edges = [
                        edge(points[1], points[2], p),
                        edge(points[2], points[0], p),
                        edge(points[0], points[1], p),
                    ];
                    if edges
                        .iter()
                        .zip(inclusive)
                        .any(|(&e, included)| e < 0.0 || (e == 0.0 && !included))
                    {
                        continue;
                    }
                    let weights = edges.map(|e| e / area);
                    let texel = uniform_texture.unwrap_or_else(|| {
                        let u = (0..3).map(|i| vertices[i].uv.x as f64 * weights[i]).sum();
                        let v = (0..3).map(|i| vertices[i].uv.y as f64 * weights[i]).sum();
                        sample(atlas, u, v)
                    });
                    let color = uniform_color.unwrap_or_else(|| {
                        std::array::from_fn(|channel| {
                            (0..3)
                                .map(|i| {
                                    f64::from(vertices[i].color.to_array()[channel]) * weights[i]
                                })
                                .sum::<f64>()
                        })
                    });
                    let mut source = [0.0; 4];
                    for (channel, value) in source.iter_mut().enumerate() {
                        *value = color[channel] * texel[channel] / 255.0;
                    }
                    let destination = &mut rgba[y as usize * size[0] as usize + x as usize];
                    let inverse_alpha = 1.0 - source[3] / 255.0;
                    for channel in 0..3 {
                        destination[channel] = (source[channel]
                            + f64::from(destination[channel]) * inverse_alpha)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                    }
                    // Opaque black backing means the output remains opaque.
                }
            }
        }
    }
    Ok(rgba)
}

fn edge(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

fn top_left(a: [f64; 2], b: [f64; 2]) -> bool {
    b[1] < a[1] || (b[1] == a[1] && b[0] > a[0])
}

fn sample(atlas: &ColorImage, u: f64, v: f64) -> [f64; 4] {
    // Font atlas uses linear filtering, clamp-to-edge, no mipmaps.
    let x = (u * atlas.size[0] as f64 - 0.5).clamp(0.0, (atlas.size[0] - 1) as f64);
    let y = (v * atlas.size[1] as f64 - 0.5).clamp(0.0, (atlas.size[1] - 1) as f64);
    let left = x.floor() as usize;
    let top = y.floor() as usize;
    let right = (left + 1).min(atlas.size[0] - 1);
    let bottom = (top + 1).min(atlas.size[1] - 1);
    let dx = x - left as f64;
    let dy = y - top as f64;
    let samples = [
        (left, top, (1.0 - dx) * (1.0 - dy)),
        (right, top, dx * (1.0 - dy)),
        (left, bottom, (1.0 - dx) * dy),
        (right, bottom, dx * dy),
    ];
    std::array::from_fn(|channel| {
        samples
            .iter()
            .map(|&(x, y, weight)| {
                f64::from(atlas.pixels[y * atlas.size[0] + x].to_array()[channel]) * weight
            })
            .sum()
    })
}

fn encode_png(size: [u32; 2], rgba: &[[u8; 4]]) -> Result<Vec<u8>, String> {
    if rgba.len() != checked_size(size)? {
        return Err("Snapshot pixel count mismatch".into());
    }
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut filtered_row = Vec::with_capacity(size[0] as usize * 4 + 1);
    for row in rgba.chunks_exact(size[0] as usize) {
        filtered_row.clear();
        filtered_row.push(0); // PNG filter: none.
        for pixel in row {
            filtered_row.extend(pixel);
        }
        zlib.write_all(&filtered_row).map_err(|e| e.to_string())?;
    }
    let compressed = zlib.finish().map_err(|e| e.to_string())?;
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::with_capacity(13);
    header.extend(size[0].to_be_bytes());
    header.extend(size[1].to_be_bytes());
    header.extend([8, 6, 0, 0, 0]); // RGBA8, deflate, no interlace.
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"sRGB", &[0]);
    chunk(&mut png, b"IDAT", &compressed);
    chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    png.extend(kind);
    png.extend(data);
    let mut crc = !0u32;
    for &byte in kind.iter().chain(data) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    png.extend((!crc).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn quad(color: Color32) -> epaint::ClippedPrimitive {
        let mut mesh = epaint::Mesh::default();
        mesh.add_colored_rect(
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(8.0, 8.0)),
            color,
        );
        epaint::ClippedPrimitive {
            clip_rect: egui::Rect::from_min_max(egui::pos2(1.0, 1.0), egui::pos2(5.0, 5.0)),
            primitive: epaint::Primitive::Mesh(mesh),
        }
    }

    #[test]
    fn clipping_blending_and_shared_edges_do_not_double_paint() {
        let atlas = ColorImage::filled([1, 1], Color32::WHITE);
        let mut primitive = quad(Color32::from_rgba_premultiplied(128, 0, 0, 128));
        let first = rasterize(&[primitive.clone()], &atlas, [8, 8], 1.0).unwrap();
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(
                    first[y * 8 + x],
                    if (1..5).contains(&x) && (1..5).contains(&y) {
                        [128, 0, 0, 255]
                    } else {
                        [0, 0, 0, 255]
                    }
                );
            }
        }
        if let epaint::Primitive::Mesh(mesh) = &mut primitive.primitive {
            for triangle in mesh.indices.as_chunks_mut::<3>().0 {
                triangle.swap(0, 2);
            }
        }
        assert_eq!(first, rasterize(&[primitive], &atlas, [8, 8], 1.0).unwrap());
    }

    #[test]
    fn atlas_filtering_and_invalid_geometry_are_explicit() {
        let atlas = ColorImage::new([2, 1], vec![Color32::RED, Color32::GREEN]);
        assert_eq!(sample(&atlas, 0.5, 0.5), [127.5, 127.5, 0.0, 255.0]);
        let mut primitive = quad(Color32::WHITE);
        if let epaint::Primitive::Mesh(mesh) = &mut primitive.primitive {
            mesh.texture_id = TextureId::User(1);
        }
        assert!(
            rasterize(&[primitive], &atlas, [8, 8], 1.0)
                .unwrap_err()
                .contains("texture")
        );
        let mut primitive = quad(Color32::WHITE);
        if let epaint::Primitive::Mesh(mesh) = &mut primitive.primitive {
            mesh.indices[0] = u32::MAX;
        }
        assert!(rasterize(&[primitive], &atlas, [8, 8], 1.0).is_err());
        assert!(checked_size([4096, 4096]).is_err());
    }

    #[test]
    fn png_has_correct_dimensions_and_lossless_pixels() {
        let pixels = vec![[12, 34, 56, 255]; 6];
        let png = encode_png([3, 2], &pixels).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[16..24], &[0, 0, 0, 3, 0, 0, 0, 2]);
        assert_eq!(&png[png.len() - 4..], &[0xae, 0x42, 0x60, 0x82]);
        let mut offset = 8;
        let mut decoded = Vec::new();
        while offset < png.len() {
            let length = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap()) as usize;
            if &png[offset + 4..offset + 8] == b"IDAT" {
                flate2::read::ZlibDecoder::new(&png[offset + 8..offset + 8 + length])
                    .read_to_end(&mut decoded)
                    .unwrap();
            }
            offset += length + 12;
        }
        let row = [0, 12, 34, 56, 255, 12, 34, 56, 255, 12, 34, 56, 255];
        assert_eq!(decoded, [row, row].concat());
    }
}
