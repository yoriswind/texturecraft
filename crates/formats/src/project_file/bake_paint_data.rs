use std::io::{Read, Write};
use std::sync::Arc;

use super::KIND;
use crate::{FormatError, MAX_IMAGE_SIZE, Result, malformed};

/// The ZIP entry stays disabled until the project version that owns it is assigned.
pub(super) const CAGE_COVERAGE_FORMAT: Option<u32> = None;

const MAGIC: [u8; 4] = *b"TCCG";
const TILE_SIDE: u32 = 32;
const TILE_TEXELS: usize = (TILE_SIDE * TILE_SIDE) as usize;
const HEADER_BYTES: u64 = 20;
const TILE_BYTES: u64 = 8 + TILE_TEXELS as u64 * 8;

type CagePaintTile = ([u32; 2], Arc<[[f32; 2]]>);

#[derive(Clone, Debug, PartialEq)]
pub struct CagePaintData {
    pub size: [u32; 2],
    pub inverted: bool,
    pub tiles: Vec<CagePaintTile>,
}

impl CagePaintData {
    pub(super) fn entry_bytes(&self) -> u64 {
        HEADER_BYTES + self.tiles.len() as u64 * TILE_BYTES
    }

    fn valid_dimensions(size: [u32; 2], count: usize) -> bool {
        let [width, height] = size;
        width > 0
            && height > 0
            && width <= MAX_IMAGE_SIZE
            && height <= MAX_IMAGE_SIZE
            && count as u64 <= u64::from(width.div_ceil(TILE_SIDE)) * u64::from(height.div_ceil(TILE_SIDE))
    }

    fn valid_tile(size: [u32; 2], coord: [u32; 2], samples: &[[f32; 2]], previous: Option<[u32; 2]>) -> bool {
        let [width, height] = size;
        let [x, y] = coord;
        samples.len() == TILE_TEXELS
            && x < width.div_ceil(TILE_SIDE)
            && y < height.div_ceil(TILE_SIDE)
            && previous.is_none_or(|previous| previous < coord)
            && samples.iter().enumerate().all(|(offset, &[coverage, amount])| {
                let within = x * TILE_SIDE + offset as u32 % TILE_SIDE < width && y * TILE_SIDE + offset as u32 / TILE_SIDE < height;
                if within { (0.0..=1.0).contains(&coverage) && (0.0..=2.0 * coverage).contains(&amount) } else { coverage == 0.0 && amount == 0.0 }
            })
    }

    pub(super) fn write(&self, writer: &mut dyn Write) -> std::io::Result<()> {
        let count = u32::try_from(self.tiles.len()).map_err(std::io::Error::other)?;
        if !Self::valid_dimensions(self.size, self.tiles.len()) {
            return Err(std::io::Error::other("invalid cage paint dimensions or tile count"));
        }

        let [width, height] = self.size;
        writer.write_all([MAGIC, width.to_le_bytes(), height.to_le_bytes(), u32::from(self.inverted).to_le_bytes(), count.to_le_bytes()].as_flattened())?;
        let mut previous = None;
        let mut encoded = [[[0; 4]; 2]; TILE_TEXELS];
        for &(coord, ref samples) in &self.tiles {
            if !Self::valid_tile(self.size, coord, samples, previous) {
                return Err(std::io::Error::other("invalid or unsorted cage paint tile"));
            }

            previous = Some(coord);
            writer.write_all(coord.map(u32::to_le_bytes).as_flattened())?;
            for (bytes, sample) in encoded.iter_mut().zip(samples.iter()) {
                *bytes = sample.map(f32::to_le_bytes);
            }
            writer.write_all(encoded.as_flattened().as_flattened())?;
        }

        Ok(())
    }

    pub(super) fn read(reader: &mut impl Read, entry_bytes: u64) -> Result<Self> {
        let invalid = |message: &str| malformed(KIND, format!("cage paint coverage: {message}"));
        let io_error = |error: std::io::Error| invalid(&error.to_string());
        let mut header = [[0; 4]; 5];
        reader.read_exact(header.as_flattened_mut()).map_err(io_error)?;
        let [magic, width, height, flags, count] = header;
        let size = [u32::from_le_bytes(width), u32::from_le_bytes(height)];
        let count = u32::from_le_bytes(count) as usize;
        let flags = u32::from_le_bytes(flags);
        if magic != MAGIC || flags > 1 || !Self::valid_dimensions(size, count) || HEADER_BYTES + count as u64 * TILE_BYTES != entry_bytes {
            return Err(invalid("invalid header or entry size"));
        }

        let out_of_memory = |_| FormatError::TooLarge("Not enough memory for cage paint coverage".into());
        let mut tiles = Vec::new();
        tiles.try_reserve_exact(count).map_err(out_of_memory)?;
        let mut previous = None;
        let mut encoded = [[[0; 4]; 2]; TILE_TEXELS];
        for _ in 0..count {
            let mut coords = [[0; 4]; 2];
            reader.read_exact(coords.as_flattened_mut()).map_err(io_error)?;
            let coord = coords.map(u32::from_le_bytes);
            reader.read_exact(encoded.as_flattened_mut().as_flattened_mut()).map_err(io_error)?;
            let mut samples = Vec::new();
            samples.try_reserve_exact(TILE_TEXELS).map_err(out_of_memory)?;
            samples.extend(encoded.iter().map(|pair| pair.map(f32::from_le_bytes)));
            if !Self::valid_tile(size, coord, &samples, previous) {
                return Err(invalid("invalid or unsorted tile"));
            }

            previous = Some(coord);
            tiles.push((coord, samples.into()));
        }
        match reader.read(&mut [0]) {
            Ok(0) => Ok(Self { size, inverted: flags == 1, tiles }),
            Ok(_) => Err(invalid("unexpected trailing bytes")),
            Err(error) => Err(io_error(error)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BakePaintData {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
    pub cage_overlay: Option<CagePaintData>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn cage_coverage_and_inversion_round_trip_without_reencoding_the_legacy_base() {
        let base = vec![0.0_f32, 0.2, 2.0, -0.75];
        let mut legacy = Vec::new();
        let layout = craft_tcraft::Layout { width: 2, height: 2, components: 1 };
        craft_tcraft::write_baked(&mut legacy, layout, &base).unwrap();
        let mut budget = craft_zip::Budget::new("test", legacy.len() as u64);
        let (_, decoded_base) = craft_tcraft::read_baked(&mut Cursor::new(&legacy), legacy.len() as u64, 1, 4, &mut budget).unwrap();
        assert_eq!(base.iter().map(|value| value.to_bits()).collect::<Vec<_>>(), decoded_base.iter().map(|value| value.to_bits()).collect::<Vec<_>>());

        let mut samples = vec![[0.0; 2]; TILE_TEXELS];
        samples[0] = [1.0, 1.0]; // Authored neutral, distinct from untouched.
        samples[1] = [0.5, 0.75];
        let overlay = CagePaintData { size: [2, 2], inverted: true, tiles: vec![([0, 0], samples.into())] };
        let mut encoded = Vec::new();
        overlay.write(&mut encoded).unwrap();
        assert_eq!(encoded.len() as u64, overlay.entry_bytes());
        assert_eq!(&encoded[..20], &[b'T', b'C', b'C', b'G', 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&encoded[28..36], &[0, 0, 128, 63, 0, 0, 128, 63]);

        let read = CagePaintData::read(&mut Cursor::new(&encoded), overlay.entry_bytes()).unwrap();
        assert_eq!(read, overlay);
        assert!(CagePaintData::read(&mut Cursor::new(&encoded[..encoded.len() - 1]), overlay.entry_bytes()).is_err());
    }
}
