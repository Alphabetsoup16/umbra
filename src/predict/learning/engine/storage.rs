//! Optional, versioned numeric checkpoint. Update inside the observation
//! transaction. A future format must not be interpreted or overwritten.
use super::*;
impl Engine {
    fn weights(&mut self) -> impl Iterator<Item = &mut f32> {
        self.linear
            .0
            .iter_mut()
            .flatten()
            .chain(self.network.input.iter_mut().flatten())
            .chain(self.network.output.iter_mut().flatten())
            .chain(self.loss.iter_mut())
    }
    pub(super) fn encode(&mut self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(2304);
        for v in self.weights() {
            buf.extend(v.to_le_bytes())
        }
        for (x, y) in &self.history {
            buf.extend(x.0.map(|i| i as u8));
            buf.push(*y as u8);
        }
        buf
    }
    pub(super) fn decode(mut buf: &[u8]) -> Option<Self> {
        let mut model = Self::default();
        for v in model.weights() {
            let (bytes, rest) = buf.split_first_chunk::<4>()?;
            *v = f32::from_le_bytes(*bytes);
            buf = rest;
            if !v.is_finite() || v.abs() > 20. {
                return None;
            }
        }
        if buf.len() > 8 * MEMORY || !buf.len().is_multiple_of(8) {
            return None;
        }
        for row in buf.as_chunks::<8>().0 {
            let features = Features::parse(std::array::from_fn(|i| row[i] as usize))?;
            let label = row[7] as usize;
            if label >= N {
                return None;
            }
            model.history.push((features, label));
        }
        Some(model)
    }
    pub(super) fn load(frame: &Frame<'_>) -> Result<Option<Self>> {
        let db = frame.db;
        if !db.table_exists(None, "predictor")? {
            return Ok(Some(Self::default()));
        }
        let row = db
            .query_row(
                "SELECT version,seen,substr(body,1,4097) FROM predictor WHERE project=?",
                [frame.project],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok(match row {
            Some((v, t, _)) if v != VERSION || t > frame.t => None,
            Some((_, t, bytes)) if t >= frame.t - 7 * DAY => Self::decode(&bytes),
            _ => Some(Self::default()),
        })
    }
    pub(super) fn save(&mut self, frame: &Frame<'_>) -> Result<()> {
        let db = frame.db;
        db.execute_batch("CREATE TABLE IF NOT EXISTS predictor(project BLOB PRIMARY KEY,version INTEGER,seen INTEGER,body BLOB)")?;
        db.execute(
            "INSERT OR REPLACE INTO predictor VALUES(?,?,?,?)",
            params![frame.project, VERSION, frame.t, self.encode()],
        )?;
        Ok(())
    }
}
