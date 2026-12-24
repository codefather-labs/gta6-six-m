use sixm_protocol::Vec3;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Game-agnostic 2D chunked spatial interest management grid.
/// Used by the authoritative server to filter entity snapshots & proximity chat
/// without depending on any game engine spatial structures.
#[derive(Debug, Clone)]
pub struct SpatialGrid {
    cell_size: f32,
    entity_cells: HashMap<Uuid, (i32, i32)>,
    cells: HashMap<(i32, i32), HashSet<Uuid>>,
}

impl SpatialGrid {
    pub fn new(cell_size: f32) -> Self {
        assert!(cell_size > 0.0, "cell_size must be positive");
        Self {
            cell_size,
            entity_cells: HashMap::new(),
            cells: HashMap::new(),
        }
    }

    pub fn cell_of(&self, pos: Vec3) -> (i32, i32) {
        (
            (pos.x / self.cell_size).floor() as i32,
            (pos.y / self.cell_size).floor() as i32,
        )
    }

    pub fn upsert(&mut self, entity_id: Uuid, pos: Vec3) {
        let new_cell = self.cell_of(pos);
        if let Some(old_cell) = self.entity_cells.insert(entity_id, new_cell) {
            if old_cell == new_cell {
                return;
            }
            if let Some(set) = self.cells.get_mut(&old_cell) {
                set.remove(&entity_id);
                if set.is_empty() {
                    self.cells.remove(&old_cell);
                }
            }
        }
        self.cells.entry(new_cell).or_default().insert(entity_id);
    }

    pub fn remove(&mut self, entity_id: Uuid) {
        if let Some(old_cell) = self.entity_cells.remove(&entity_id) {
            if let Some(set) = self.cells.get_mut(&old_cell) {
                set.remove(&entity_id);
                if set.is_empty() {
                    self.cells.remove(&old_cell);
                }
            }
        }
    }

    /// Returns all entities within `cell_radius` Chebyshev cells of `pos` (inclusive).
    pub fn query_nearby(&self, pos: Vec3, cell_radius: i32) -> Vec<Uuid> {
        let (cx, cy) = self.cell_of(pos);
        let mut out = Vec::new();
        for dx in -cell_radius..=cell_radius {
            for dy in -cell_radius..=cell_radius {
                if let Some(set) = self.cells.get(&(cx + dx, cy + dy)) {
                    out.extend(set.iter().copied());
                }
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.entity_cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entity_cells.is_empty()
    }
}
