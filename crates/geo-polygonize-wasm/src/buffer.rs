use geo_polygonize_core::{Coord3D, Line3D};

pub struct BufferError {
    pub name: &'static str,
    pub message: String,
}

#[doc(hidden)]
pub fn parse_buffer_lines(
    coords: &[f64],
    offsets: &[u32],
    stride: u8,
    line_ids: Option<&[u32]>,
) -> Result<Vec<Line3D>, BufferError> {
    parse_buffer_line_strings(coords, offsets, stride, line_ids).map(|(lines, _)| lines)
}

/// Flattened segments, and the number of segments in each line string.
pub(crate) fn parse_buffer_line_strings(
    coords: &[f64],
    offsets: &[u32],
    stride: u8,
    line_ids: Option<&[u32]>,
) -> Result<(Vec<Line3D>, Vec<usize>), BufferError> {
    if stride != 2 && stride != 3 {
        return Err(BufferError {
            name: "InvalidArgumentType",
            message: "stride must be 2 or 3".to_string(),
        });
    }
    if let Some(ids) = line_ids {
        if !offsets.is_empty() && ids.len() != offsets.len() {
            return Err(BufferError {
                name: "InvalidBufferShape",
                message: format!(
                    "line_ids length {} does not match line count {}",
                    ids.len(),
                    offsets.len()
                ),
            });
        }
    }

    let stride = usize::from(stride);
    let segment_count = offsets
        .iter()
        .enumerate()
        .try_fold(0usize, |count, (i, &start)| {
            let end = offsets
                .get(i + 1)
                .map_or(coords.len() / stride, |&offset| offset as usize);
            count.checked_add(end.saturating_sub(start as usize).saturating_sub(1))
        })
        .ok_or_else(|| BufferError {
            name: "ResourceLimitExceeded",
            message: "input segment count exceeds addressable capacity".to_string(),
        })?;
    let mut lines = Vec::with_capacity(segment_count);
    let mut segment_counts = Vec::with_capacity(offsets.len());
    for (i, &start) in offsets.iter().enumerate() {
        let start = start as usize;
        let end = offsets
            .get(i + 1)
            .map_or(coords.len() / stride, |&offset| offset as usize);
        if start > end {
            return Err(BufferError {
                name: "InvalidInput",
                message: format!(
                    "Invalid offsets: start offset ({start}) is greater than end offset ({end}) at index {i}"
                ),
            });
        }
        let coordinate_end = end.checked_mul(stride).ok_or_else(|| BufferError {
            name: "InvalidArgumentType",
            message: "Invalid offsets: calculated end offset exceeds coordinate capacity"
                .to_string(),
        })?;
        if coordinate_end > coords.len() {
            return Err(BufferError {
                name: "InvalidArgumentType",
                message: format!(
                    "Invalid offsets: calculated end offset {coordinate_end} exceeds coordinate capacity {} for stride {stride}",
                    coords.len()
                ),
            });
        }

        let line_id = line_ids.map_or(0, |ids| ids[i]);
        segment_counts.push(end.saturating_sub(1).saturating_sub(start));
        for j in start..end.saturating_sub(1) {
            let index = j * stride;
            let next = (j + 1) * stride;
            lines.push(Line3D::new(
                Coord3D::new(
                    coords[index],
                    coords[index + 1],
                    if stride == 3 { coords[index + 2] } else { 0.0 },
                ),
                Coord3D::new(
                    coords[next],
                    coords[next + 1],
                    if stride == 3 { coords[next + 2] } else { 0.0 },
                ),
                line_id,
            ));
        }
    }
    Ok((lines, segment_counts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_counts_follow_offsets() {
        let coords = [0., 0., 1., 0., 1., 0., 1., 1., 0., 1., 5., 5.];
        let Ok((lines, counts)) = parse_buffer_line_strings(&coords, &[0, 2, 5], 2, None) else {
            panic!("valid buffers");
        };
        assert_eq!(lines.len(), 3);
        assert_eq!(counts, [1, 2, 0]);
    }
}
