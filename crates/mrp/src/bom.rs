use std::collections::{BTreeMap, HashMap, VecDeque};

use bomcad_erp_core::{ErpError, ErpResult, PartId, PlantId};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Directed parent -> child Bill of Materials relationship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomEdge {
    pub parent: PartId,
    pub child: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per: Decimal,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed_qty: bool,
    /// Optional component scrap allowance as a decimal fraction (e.g. `0.05` = 5% scrap).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub scrap_rate: Decimal,
}

impl BomEdge {
    pub fn new(parent: impl Into<PartId>, child: impl Into<PartId>, qty_per: Decimal) -> Self {
        Self {
            parent: parent.into(),
            child: child.into(),
            qty_per,
            fixed_qty: false,
            scrap_rate: Decimal::ZERO,
        }
    }

    /// Constructs a co-product / by-product yield edge (`qty_per < 0`, SAP `531` receipt).
    pub fn by_product(
        parent: impl Into<PartId>,
        child: impl Into<PartId>,
        yield_qty_per: Decimal,
    ) -> Self {
        Self {
            parent: parent.into(),
            child: child.into(),
            qty_per: -yield_qty_per.abs(),
            fixed_qty: false,
            scrap_rate: Decimal::ZERO,
        }
    }

    /// Returns `true` when this edge represents a negative co-product / by-product yield.
    pub fn is_by_product(&self) -> bool {
        self.qty_per < Decimal::ZERO
    }

    pub fn with_scrap_rate(mut self, scrap_rate: Decimal) -> Self {
        self.scrap_rate = scrap_rate;
        self
    }

    /// Effective component quantity per 1 parent unit including scrap allowance
    /// (by-product negative yields are returned as-is without scrap inflation).
    /// Returns an error on Decimal overflow.
    pub fn checked_effective_qty_per(&self) -> ErpResult<Decimal> {
        if self.fixed_qty && (self.qty_per <= Decimal::ZERO || !self.scrap_rate.is_zero()) {
            return Err(ErpError::Validation(format!(
                "{} requires a positive batch total with waste included.",
                self.child
            )));
        }
        if self.qty_per < Decimal::ZERO {
            return Ok(self.qty_per);
        }
        let factor = Decimal::ONE.checked_add(self.scrap_rate).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing scrap factor for BOM edge {} -> {}",
                self.parent, self.child
            ))
        })?;
        self.qty_per.checked_mul(factor).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing effective_qty_per for BOM edge {} -> {}",
                self.parent, self.child
            ))
        })
    }

    /// Effective component quantity per 1 parent unit including scrap allowance.
    pub fn effective_qty_per(&self) -> Decimal {
        self.checked_effective_qty_per().unwrap_or(Decimal::MAX)
    }
}

/// Compact, cache-friendly CSR (Compressed Sparse Row) multi-level BOM representation
/// using dense `u32` part indices and precomputed Low-Level Codes (LLC).
#[derive(Debug, Clone)]
pub struct CompactBom {
    pub part_to_idx: HashMap<PartId, u32>,
    pub idx_to_part: Vec<PartId>,
    /// CSR row offsets of length `num_parts + 1`.
    pub parent_offsets: Vec<u32>,
    /// Flat child part indices for each parent's outgoing edges.
    pub child_indices: Vec<u32>,
    /// Flat effective qty per unit (`qty_per * (1 + scrap_rate)`) aligned with `child_indices`.
    pub effective_qty_per: Vec<Decimal>,
    /// Low-Level Code per part (`0` = top-level end item; `llc[child] >= llc[parent] + 1`).
    pub llc: Vec<u32>,
    pub max_llc: u32,
    /// CSR offsets grouping `level_parts` by LLC (`len = max_llc + 2`).
    pub level_offsets: Vec<usize>,
    /// Part indices grouped contiguously by LLC (`0..=max_llc`).
    pub level_parts: Vec<u32>,
}

impl CompactBom {
    /// Builds a CSR BOM from part IDs and directed BOM edges, running Kahn's topological sort
    /// to compute Low-Level Codes (LLC) and detect any BOM cycles.
    pub fn build(parts: &[PartId], edges: &[BomEdge]) -> ErpResult<Self> {
        let mut part_to_idx: HashMap<PartId, u32> = HashMap::with_capacity(parts.len());
        let mut idx_to_part: Vec<PartId> = Vec::with_capacity(parts.len());

        let mut intern = |p: &PartId| -> u32 {
            if let Some(&idx) = part_to_idx.get(p) {
                idx
            } else {
                let idx = idx_to_part.len() as u32;
                part_to_idx.insert(p.clone(), idx);
                idx_to_part.push(p.clone());
                idx
            }
        };

        for p in parts {
            intern(p);
        }
        for e in edges {
            if e.qty_per.is_zero() {
                return Err(ErpError::Validation(format!(
                    "BOM edge {} -> {} must have non-zero qty_per, got {}",
                    e.parent, e.child, e.qty_per
                )));
            }
            if e.scrap_rate < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "BOM edge {} -> {} must have scrap_rate >= 0, got {}",
                    e.parent, e.child, e.scrap_rate
                )));
            }
            intern(&e.parent);
            intern(&e.child);
        }

        let n = idx_to_part.len();
        let mut counts = vec![0u32; n];
        let mut resolved_edges = Vec::with_capacity(edges.len());
        for e in edges {
            let p_idx = part_to_idx[&e.parent];
            let c_idx = part_to_idx[&e.child];
            if p_idx == c_idx {
                return Err(ErpError::Validation(format!(
                    "BOM cycle detected: self-loop on part '{}'",
                    e.parent
                )));
            }
            counts[p_idx as usize] += 1;
            resolved_edges.push((p_idx, c_idx, e.checked_effective_qty_per()?));
        }

        let mut parent_offsets = vec![0u32; n + 1];
        for i in 0..n {
            parent_offsets[i + 1] = parent_offsets[i] + counts[i];
        }
        let total_edges = parent_offsets[n] as usize;
        let mut child_indices = vec![0u32; total_edges];
        let mut effective_qty_per = vec![Decimal::ZERO; total_edges];
        let mut cursor = parent_offsets[..n].to_vec();

        let mut in_degree = vec![0u32; n];
        for (p_idx, c_idx, eff_qty) in resolved_edges {
            let slot = cursor[p_idx as usize] as usize;
            cursor[p_idx as usize] += 1;
            child_indices[slot] = c_idx;
            effective_qty_per[slot] = eff_qty;
            in_degree[c_idx as usize] += 1;
        }

        // Compute Low-Level Codes via Kahn's algorithm.
        let mut llc = vec![0u32; n];
        let mut queue = VecDeque::new();
        for (idx, &deg) in in_degree.iter().enumerate() {
            if deg == 0 {
                queue.push_back(idx as u32);
            }
        }

        let mut visited = 0usize;
        let mut max_llc = 0u32;
        while let Some(u) = queue.pop_front() {
            visited += 1;
            let u_llc = llc[u as usize];
            if u_llc > max_llc {
                max_llc = u_llc;
            }
            let start = parent_offsets[u as usize] as usize;
            let end = parent_offsets[u as usize + 1] as usize;
            for &v in &child_indices[start..end] {
                let candidate = u_llc + 1;
                if candidate > llc[v as usize] {
                    llc[v as usize] = candidate;
                }
                in_degree[v as usize] -= 1;
                if in_degree[v as usize] == 0 {
                    queue.push_back(v);
                }
            }
        }

        if visited != n {
            let cycle_desc = Self::find_cycle_path(
                n,
                &parent_offsets,
                &child_indices,
                &in_degree,
                &idx_to_part,
            );
            return Err(ErpError::Validation(format!(
                "BOM cycle detected: {cycle_desc}"
            )));
        }

        // Bucket parts by LLC into contiguous CSR arrays.
        let num_levels = (max_llc as usize) + 1;
        let mut level_counts = vec![0usize; num_levels];
        for &l in &llc {
            level_counts[l as usize] += 1;
        }
        let mut level_offsets = vec![0usize; num_levels + 1];
        for l in 0..num_levels {
            level_offsets[l + 1] = level_offsets[l] + level_counts[l];
        }
        let mut level_parts = vec![0u32; n];
        let mut lcursor = level_offsets[..num_levels].to_vec();
        for (idx, &l) in llc.iter().enumerate() {
            let slot = lcursor[l as usize];
            lcursor[l as usize] += 1;
            level_parts[slot] = idx as u32;
        }

        Ok(Self {
            part_to_idx,
            idx_to_part,
            parent_offsets,
            child_indices,
            effective_qty_per,
            llc,
            max_llc,
            level_offsets,
            level_parts,
        })
    }

    fn find_cycle_path(
        n: usize,
        parent_offsets: &[u32],
        child_indices: &[u32],
        remaining_in_degree: &[u32],
        idx_to_part: &[PartId],
    ) -> String {
        // DFS among nodes still having remaining_in_degree > 0 to produce an explicit cycle chain.
        let mut color = vec![0u8; n]; // 0 = unvisited, 1 = on stack, 2 = done
        let mut stack = Vec::new();
        for start in 0..n {
            if remaining_in_degree[start] == 0 || color[start] != 0 {
                continue;
            }
            if let Some(cycle) = Self::dfs_cycle(
                start as u32,
                parent_offsets,
                child_indices,
                remaining_in_degree,
                &mut color,
                &mut stack,
            ) {
                return cycle
                    .into_iter()
                    .map(|idx| idx_to_part[idx as usize].0.as_str())
                    .collect::<Vec<_>>()
                    .join(" -> ");
            }
        }
        "cyclic dependency".into()
    }

    fn dfs_cycle(
        u: u32,
        parent_offsets: &[u32],
        child_indices: &[u32],
        remaining_in_degree: &[u32],
        color: &mut [u8],
        stack: &mut Vec<u32>,
    ) -> Option<Vec<u32>> {
        color[u as usize] = 1;
        stack.push(u);
        let s = parent_offsets[u as usize] as usize;
        let e = parent_offsets[u as usize + 1] as usize;
        for &v in &child_indices[s..e] {
            if remaining_in_degree[v as usize] == 0 {
                continue;
            }
            if color[v as usize] == 1 {
                let pos = stack.iter().position(|&x| x == v).unwrap_or(0);
                let mut cyc = stack[pos..].to_vec();
                cyc.push(v);
                return Some(cyc);
            }
            if color[v as usize] == 0 {
                if let Some(cyc) =
                    Self::dfs_cycle(v, parent_offsets, child_indices, remaining_in_degree, color, stack)
                {
                    return Some(cyc);
                }
            }
        }
        stack.pop();
        color[u as usize] = 2;
        None
    }

    pub fn num_parts(&self) -> usize {
        self.idx_to_part.len()
    }

    pub fn num_edges(&self) -> usize {
        self.child_indices.len()
    }

    pub fn children_of(&self, parent_idx: u32) -> (&[u32], &[Decimal]) {
        let s = self.parent_offsets[parent_idx as usize] as usize;
        let e = self.parent_offsets[parent_idx as usize + 1] as usize;
        (&self.child_indices[s..e], &self.effective_qty_per[s..e])
    }

    pub fn parts_at_level(&self, level: u32) -> &[u32] {
        let l = level as usize;
        if l >= self.level_offsets.len().saturating_sub(1) {
            return &[];
        }
        &self.level_parts[self.level_offsets[l]..self.level_offsets[l + 1]]
    }

    pub fn llc_of(&self, part: &PartId) -> Option<u32> {
        self.part_to_idx.get(part).map(|&idx| self.llc[idx as usize])
    }
}

/// Plant-scoped directed parent -> child Bill of Materials edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantBomEdge {
    pub plant: PlantId,
    pub parent: PartId,
    pub child: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per: Decimal,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed_qty: bool,
    /// Optional component scrap allowance as a decimal fraction (e.g. `0.05` = 5% scrap).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub scrap_rate: Decimal,
}

impl PlantBomEdge {
    pub fn new(
        plant: impl Into<PlantId>,
        parent: impl Into<PartId>,
        child: impl Into<PartId>,
        qty_per: Decimal,
    ) -> Self {
        Self {
            plant: plant.into(),
            parent: parent.into(),
            child: child.into(),
            qty_per,
            fixed_qty: false,
            scrap_rate: Decimal::ZERO,
        }
    }

    /// Constructs a plant-scoped co-product / by-product yield edge (`qty_per < 0`, SAP `531`).
    pub fn by_product(
        plant: impl Into<PlantId>,
        parent: impl Into<PartId>,
        child: impl Into<PartId>,
        yield_qty_per: Decimal,
    ) -> Self {
        Self {
            plant: plant.into(),
            parent: parent.into(),
            child: child.into(),
            qty_per: -yield_qty_per.abs(),
            fixed_qty: false,
            scrap_rate: Decimal::ZERO,
        }
    }

    pub fn is_by_product(&self) -> bool {
        self.qty_per < Decimal::ZERO
    }

    pub fn with_scrap_rate(mut self, scrap_rate: Decimal) -> Self {
        self.scrap_rate = scrap_rate;
        self
    }

    pub fn checked_effective_qty_per(&self) -> ErpResult<Decimal> {
        if self.fixed_qty && (self.qty_per <= Decimal::ZERO || !self.scrap_rate.is_zero()) {
            return Err(ErpError::Validation(format!(
                "{} requires a positive batch total with waste included.",
                self.child
            )));
        }
        if self.qty_per < Decimal::ZERO {
            return Ok(self.qty_per);
        }
        let factor = Decimal::ONE.checked_add(self.scrap_rate).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing scrap factor for plant BOM edge ({}) {} -> {}",
                self.plant, self.parent, self.child
            ))
        })?;
        self.qty_per.checked_mul(factor).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing effective_qty_per for plant BOM edge ({}) {} -> {}",
                self.plant, self.parent, self.child
            ))
        })
    }
}

/// Edge classification inside the combined multi-plant BOM + STO + Discontinuation DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultiPlantEdgeKind {
    /// Standard parent -> child BOM explosion edge (effective qty per parent unit).
    Bom,
    /// `SOBSL=40` cross-plant Stock Transfer Order dependency (`dest_plant -> source_plant`).
    StockTransfer,
    /// `DISKZ=1` material discontinuation redirect (`discontinued_part -> followup_part`).
    Discontinuation,
}

/// Directed edge between two `(PartId, PlantId)` planning nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiPlantDagEdge {
    pub from: (PartId, PlantId),
    pub to: (PartId, PlantId),
    pub kind: MultiPlantEdgeKind,
    pub effective_qty_per: Decimal,
    pub fixed_qty: bool,
}

/// Combined multi-plant BOM + STO (`SOBSL=40`) + Discontinuation Low-Level Code DAG.
///
/// Guarantees that:
/// - Every BOM parent is processed strictly before its child (`llc[child] >= llc[parent] + 1`)
/// - Every receiving plant of an STO is processed strictly before its supplying `source_plant`
/// - Every discontinued part is processed strictly before its `followup_part`
/// - Any BOM cycle or cross-plant STO transfer cycle is rejected with an explicit cycle path.
#[derive(Debug, Clone)]
pub struct MultiPlantBom {
    pub node_to_idx: BTreeMap<(PartId, PlantId), u32>,
    pub idx_to_node: Vec<(PartId, PlantId)>,
    pub bom_children: Vec<Vec<(u32, Decimal, bool)>>,
    pub llc: Vec<u32>,
    pub max_llc: u32,
    pub level_nodes: Vec<Vec<u32>>,
}

impl MultiPlantBom {
    pub fn build(
        nodes: &[(PartId, PlantId)],
        edges: &[MultiPlantDagEdge],
    ) -> ErpResult<Self> {
        let mut node_to_idx: BTreeMap<(PartId, PlantId), u32> = BTreeMap::new();
        let mut idx_to_node: Vec<(PartId, PlantId)> = Vec::new();

        let mut intern = |node: &(PartId, PlantId)| -> u32 {
            if let Some(&idx) = node_to_idx.get(node) {
                idx
            } else {
                let idx = idx_to_node.len() as u32;
                node_to_idx.insert(node.clone(), idx);
                idx_to_node.push(node.clone());
                idx
            }
        };

        for n in nodes {
            intern(n);
        }
        for e in edges {
            if e.kind == MultiPlantEdgeKind::Bom && e.effective_qty_per.is_zero() {
                return Err(ErpError::Validation(format!(
                    "BOM edge ({}@{}) -> ({}@{}) must have non-zero qty_per",
                    e.from.0, e.from.1, e.to.0, e.to.1
                )));
            }
            intern(&e.from);
            intern(&e.to);
        }

        let n = idx_to_node.len();
        let mut all_adj: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut bom_children: Vec<Vec<(u32, Decimal, bool)>> = vec![Vec::new(); n];
        let mut in_degree: Vec<u32> = vec![0; n];

        for e in edges {
            let u = node_to_idx[&e.from];
            let v = node_to_idx[&e.to];
            if u == v {
                let kind_label = match e.kind {
                    MultiPlantEdgeKind::Bom => "BOM",
                    MultiPlantEdgeKind::StockTransfer => "STO transfer",
                    MultiPlantEdgeKind::Discontinuation => "discontinuation follow-up",
                };
                return Err(ErpError::Validation(format!(
                    "{kind_label} cycle detected: self-loop on '{}@{}'",
                    e.from.0, e.from.1
                )));
            }
            all_adj[u as usize].push(v);
            in_degree[v as usize] += 1;
            if e.kind == MultiPlantEdgeKind::Bom {
                bom_children[u as usize].push((v, e.effective_qty_per, e.fixed_qty));
            }
        }

        // Kahn's topological sort across the combined BOM + STO + Discontinuation DAG.
        let mut llc = vec![0u32; n];
        let mut queue = VecDeque::new();
        for (idx, &deg) in in_degree.iter().enumerate() {
            if deg == 0 {
                queue.push_back(idx as u32);
            }
        }

        let mut visited = 0usize;
        let mut max_llc = 0u32;
        while let Some(u) = queue.pop_front() {
            visited += 1;
            let u_llc = llc[u as usize];
            if u_llc > max_llc {
                max_llc = u_llc;
            }
            for &v in &all_adj[u as usize] {
                let cand = u_llc + 1;
                if cand > llc[v as usize] {
                    llc[v as usize] = cand;
                }
                in_degree[v as usize] -= 1;
                if in_degree[v as usize] == 0 {
                    queue.push_back(v);
                }
            }
        }

        if visited != n {
            let cycle_desc = Self::find_cycle_path(n, &all_adj, &in_degree, &idx_to_node);
            return Err(ErpError::Validation(format!(
                "BOM/STO cycle detected: {cycle_desc}"
            )));
        }

        let mut level_nodes: Vec<Vec<u32>> = vec![Vec::new(); (max_llc as usize) + 1];
        for (idx, &l) in llc.iter().enumerate() {
            level_nodes[l as usize].push(idx as u32);
        }
        // Sort nodes deterministically within each LLC level by `(part_id, plant_id)`.
        for bucket in &mut level_nodes {
            bucket.sort_by(|&a, &b| idx_to_node[a as usize].cmp(&idx_to_node[b as usize]));
        }

        Ok(Self {
            node_to_idx,
            idx_to_node,
            bom_children,
            llc,
            max_llc,
            level_nodes,
        })
    }

    fn find_cycle_path(
        n: usize,
        adj: &[Vec<u32>],
        remaining_in_degree: &[u32],
        idx_to_node: &[(PartId, PlantId)],
    ) -> String {
        let mut color = vec![0u8; n];
        let mut stack = Vec::new();
        for start in 0..n {
            if remaining_in_degree[start] == 0 || color[start] != 0 {
                continue;
            }
            if let Some(cycle) = Self::dfs_cycle(
                start as u32,
                adj,
                remaining_in_degree,
                &mut color,
                &mut stack,
            ) {
                return cycle
                    .into_iter()
                    .map(|idx| {
                        let (p, pl) = &idx_to_node[idx as usize];
                        format!("{}@{}", p.0, pl.0)
                    })
                    .collect::<Vec<_>>()
                    .join(" -> ");
            }
        }
        "cyclic dependency".into()
    }

    fn dfs_cycle(
        u: u32,
        adj: &[Vec<u32>],
        remaining_in_degree: &[u32],
        color: &mut [u8],
        stack: &mut Vec<u32>,
    ) -> Option<Vec<u32>> {
        color[u as usize] = 1;
        stack.push(u);
        for &v in &adj[u as usize] {
            if remaining_in_degree[v as usize] == 0 {
                continue;
            }
            if color[v as usize] == 1 {
                let pos = stack.iter().position(|&x| x == v).unwrap_or(0);
                let mut cyc = stack[pos..].to_vec();
                cyc.push(v);
                return Some(cyc);
            }
            if color[v as usize] == 0 {
                if let Some(cyc) = Self::dfs_cycle(v, adj, remaining_in_degree, color, stack) {
                    return Some(cyc);
                }
            }
        }
        stack.pop();
        color[u as usize] = 2;
        None
    }

    pub fn nodes_at_level(&self, level: u32) -> &[u32] {
        self.level_nodes
            .get(level as usize)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}
