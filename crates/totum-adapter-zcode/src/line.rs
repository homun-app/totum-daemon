use std::io::{self, BufRead};

/// Legge una riga JSON del figlio entro `limit` byte; oltre il limite scarta la
/// riga e restituisce un vettore vuoto, mai memoria non limitata.
pub fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut output = Vec::new();
    let mut overflow = false;
    let mut saw_any = false;

    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            if !saw_any {
                return Ok(None);
            }
            return Ok(Some(if overflow { Vec::new() } else { output }));
        }
        saw_any = true;
        if let Some(position) = chunk.iter().position(|byte| *byte == b'\n') {
            if !overflow {
                let remaining = limit.saturating_sub(output.len());
                if position > remaining {
                    overflow = true;
                } else {
                    output.extend_from_slice(&chunk[..position]);
                }
            }
            reader.consume(position + 1);
            return Ok(Some(if overflow { Vec::new() } else { output }));
        }
        let length = chunk.len();
        if !overflow {
            let remaining = limit.saturating_sub(output.len());
            if length > remaining {
                output.extend_from_slice(&chunk[..remaining]);
                overflow = true;
            } else {
                output.extend_from_slice(chunk);
            }
        }
        reader.consume(length);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_lines_and_discards_overflow() {
        let data = b"one\ntoolong\nthree";
        let mut cursor = Cursor::new(&data[..]);
        assert_eq!(
            read_bounded_line(&mut cursor, 8).unwrap().unwrap(),
            b"one".to_vec()
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 4).unwrap().unwrap(),
            Vec::<u8>::new()
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 8).unwrap().unwrap(),
            b"three".to_vec()
        );
        assert!(read_bounded_line(&mut cursor, 8).unwrap().is_none());
    }
}
