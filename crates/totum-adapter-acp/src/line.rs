use std::io::{self, BufRead};

/// Una riga letta dal figlio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// I byte della riga, senza il newline finale.
    Text(Vec<u8>),
    /// La riga supera il limite: è stata scartata tutta, senza allocate oltre
    /// `limit`.
    Oversized,
}

/// Legge una riga JSON del figlio entro `limit` byte; oltre il limite scarta la
/// riga e la segnala come [`Line::Oversized`], mai memoria non limitata.
/// `None` a fine flusso.
pub fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<Option<Line>> {
    let mut output = Vec::new();
    let mut overflow = false;
    let mut saw_any = false;

    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            if !saw_any {
                return Ok(None);
            }
            break;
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
            break;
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
    Ok(Some(if overflow {
        Line::Oversized
    } else {
        Line::Text(output)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_lines_and_reports_overflow() {
        let data = b"one\ntoolong\nthree";
        let mut cursor = Cursor::new(&data[..]);
        assert_eq!(
            read_bounded_line(&mut cursor, 8).unwrap(),
            Some(Line::Text(b"one".to_vec()))
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 4).unwrap(),
            Some(Line::Oversized)
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 8).unwrap(),
            Some(Line::Text(b"three".to_vec()))
        );
        assert_eq!(read_bounded_line(&mut cursor, 8).unwrap(), None);
    }

    #[test]
    fn empty_lines_and_chunks_are_handled() {
        // Righe vuote, un newline finale e righe spezzate su più chunk.
        let data = b"\n{\"a\":1}\n\nx";
        let mut cursor = Cursor::new(&data[..]);
        assert_eq!(
            read_bounded_line(&mut cursor, 64).unwrap(),
            Some(Line::Text(Vec::new()))
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 64).unwrap(),
            Some(Line::Text(b"{\"a\":1}".to_vec()))
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 64).unwrap(),
            Some(Line::Text(Vec::new()))
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 64).unwrap(),
            Some(Line::Text(b"x".to_vec()))
        );
        assert_eq!(read_bounded_line(&mut cursor, 64).unwrap(), None);

        struct Chunks<'a>(Vec<&'a [u8]>);
        impl BufRead for Chunks<'_> {
            fn fill_buf(&mut self) -> io::Result<&[u8]> {
                Ok(self.0.first().copied().unwrap_or_default())
            }
            fn consume(&mut self, amount: usize) {
                let chunk = self.0[0];
                self.0[0] = &chunk[amount..];
                if self.0[0].is_empty() {
                    self.0.remove(0);
                }
            }
        }
        impl io::Read for Chunks<'_> {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                unreachable!("nessuna lettura diretta")
            }
        }
        let mut chunks = Chunks(vec![&b"ab"[..], &b"cd\ne"[..], &b"f\n"[..]]);
        assert_eq!(
            read_bounded_line(&mut chunks, 8).unwrap(),
            Some(Line::Text(b"abcd".to_vec()))
        );
        assert_eq!(
            read_bounded_line(&mut chunks, 8).unwrap(),
            Some(Line::Text(b"ef".to_vec()))
        );
        // Il limite conta i byte della riga: la riga seguente supera 3 byte a
        // metà del secondo chunk.
        let mut chunks = Chunks(vec![&b"ab"[..], &b"cdef\n"[..]]);
        assert_eq!(
            read_bounded_line(&mut chunks, 3).unwrap(),
            Some(Line::Oversized)
        );
    }
}
