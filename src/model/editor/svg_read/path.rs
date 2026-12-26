use super::geometry::{Affine, ArcArguments, Geometry, P};
use super::{Numbers, Result, SvgReadError};

#[derive(Clone, Copy)]
enum Control {
    None,
    Cubic(P),
    Quadratic(P),
}

pub(super) fn read(text: &str, map: Affine, geometry: &mut Geometry) -> Result<()> {
    let mut data = Numbers::new(text);
    let mut command = None;
    let mut current = P::ZERO;
    let mut subpath = P::ZERO;
    let mut previous = Control::None;
    while data.peek().is_some() {
        if let Some(next) = data.command() {
            if command.is_none() && !matches!(next, b'M' | b'm') {
                return Err(SvgReadError::Invalid("path (expected a move command)"));
            }
            command = Some(next);
        }
        let command_byte = command.ok_or(SvgReadError::Invalid("path (expected a move command)"))?;
        let kind = command_byte.to_ascii_uppercase();
        let relative = command_byte.is_ascii_lowercase();
        let offset = if relative { current } else { P::ZERO };
        let point = |data: &mut Numbers<'_>| (data.point()? + offset).checked();
        let mut control = Control::None;
        let end = match kind {
            b'M' => {
                subpath = point(&mut data)?;
                command = Some(if relative { b'l' } else { b'L' });
                subpath
            }
            b'L' | b'H' | b'V' => {
                let end = match kind {
                    b'H' => P::new(data.number()? + offset.x, current.y),
                    b'V' => P::new(current.x, data.number()? + offset.y),
                    _ => point(&mut data)?,
                };
                geometry.line(map, current, end)?;
                end
            }
            b'C' | b'S' => {
                let first = if kind == b'C' {
                    point(&mut data)?
                } else if let Control::Cubic(last) = previous {
                    current + (current - last)
                } else {
                    current
                };
                let second = point(&mut data)?;
                let end = point(&mut data)?;
                geometry.cubic(map, [current, first, second, end])?;
                control = Control::Cubic(second);
                end
            }
            b'Q' | b'T' => {
                let middle = if kind == b'Q' {
                    point(&mut data)?
                } else if let Control::Quadratic(last) = previous {
                    current + (current - last)
                } else {
                    current
                };
                let end = point(&mut data)?;
                geometry.cubic(map, [
                    current,
                    current * (1.0 / 3.0) + middle * (2.0 / 3.0),
                    end * (1.0 / 3.0) + middle * (2.0 / 3.0),
                    end,
                ])?;
                control = Control::Quadratic(middle);
                end
            }
            b'A' => {
                let arc = ArcArguments {
                    radii: data.point()?,
                    rotation: data.number()?,
                    large: data.flag()?,
                    forward: data.flag()?,
                };
                let end = point(&mut data)?;
                geometry.endpoint_arc(map, current, end, arc)?;
                end
            }
            b'Z' => {
                geometry.line(map, current, subpath)?;
                if data.peek().is_some_and(|next| !next.is_ascii_alphabetic()) {
                    return Err(SvgReadError::Invalid("path after close command"));
                }
                subpath
            }
            _ => return Err(SvgReadError::Invalid("path command")),
        };
        current = end;
        previous = control;
    }
    Ok(())
}
