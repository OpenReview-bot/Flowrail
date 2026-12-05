use crate::graph::{CodebaseGraph, EdgeConfidence, EdgeKind, NodeRole, SemanticNode};
use crate::pruning::{PruneEvaluator, PrunedNodeRecord, PruningConfig};
use anyhow::{Result, anyhow};
use petgraph::Direction;
use petgraph::algo::kosaraju_scc;
use petgraph::graph::NodeIndex;
use petgraph::visit::EdgeRef;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SliceIntent {
    ReadFlow,
    MutateContract,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GateStatus {
    Unlocked,
    Locked,
    Verified,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlastRiskLevel {
    SafeInternal,
    Moderate,
    HighContagion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalDependent {
    pub symbol_id: String,
    pub file_path: String,
    pub call_site_line: usize,
    pub edge_kind: EdgeKind,
    #[serde(default)]
    pub confidence: EdgeConfidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlastRadiusReport {
    pub contagion_index: usize,
    pub risk_level: BlastRiskLevel,
    pub external_dependents: Vec<ExternalDependent>,
    #[serde(default)]
    pub has_ambiguous_dependents: bool,
    #[serde(default)]
    pub co_changed_files: Vec<String>,
}

impl Default for BlastRadiusReport {
    fn default() -> Self {
        Self {
            contagion_index: 0,
            risk_level: BlastRiskLevel::SafeInternal,
            external_dependents: Vec::new(),
            has_ambiguous_dependents: false,
            co_changed_files: Vec::new(),
        }
    }
}

impl BlastRadiusReport {
    pub fn safe_internal() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorridorGate {
    pub gate_index: usize,
    pub status: GateStatus,
    pub node: SemanticNode,
    pub upstream_contracts: Vec<String>,
    pub downstream_in_corridor: Vec<String>,
    pub blast_radius: BlastRadiusReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorridorPlan {
    pub corridor_id: String,
    pub intent: SliceIntent,
    pub entry_gate_symbol: String,
    pub target_mutation_symbol: Option<String>,
    pub gates: Vec<CorridorGate>,
    pub pruned_nodes: Vec<PrunedNodeRecord>,
}

pub struct CorridorSlicer;

impl CorridorSlicer {
    #[inline]
    pub fn slice(
        graph: &CodebaseGraph,
        entry: &str,
        intent: SliceIntent,
        target: Option<&str>,
        config: &PruningConfig,
    ) -> Result<CorridorPlan> {
        Self::build_corridor(graph, entry, intent, target, config)
    }

    pub fn build_corridor(
        graph: &CodebaseGraph,
        entry_symbol: &str,
        intent: SliceIntent,
        target_mutation_symbol: Option<&str>,
        config: &PruningConfig,
    ) -> Result<CorridorPlan> {
        let entry_idx = graph.resolve_symbol(entry_symbol).ok_or_else(|| {
            let dot_candidate = format!("{}.", entry_symbol);
            if graph.resolve_symbol(&dot_candidate).is_some() {
                anyhow!(
                    "Entry symbol '{}' not found in semantic graph. Did you mean '{}'?",
                    entry_symbol,
                    dot_candidate
                )
            } else {
                let mut suggestions: Vec<String> = graph
                    .graph
                    .node_weights()
                    .filter(|n| {
                        n.symbol_id.contains(entry_symbol)
                            || n.display_name.eq_ignore_ascii_case(entry_symbol)
                    })
                    .map(|n| n.symbol_id.clone())
                    .take(3)
                    .collect();
                suggestions.sort();
                if suggestions.is_empty() {
                    anyhow!(
                        "Entry symbol '{}' not found in semantic graph",
                        entry_symbol
                    )
                } else {
                    anyhow!(
                        "Entry symbol '{}' not found in semantic graph. Similar symbols: {}",
                        entry_symbol,
                        suggestions.join(", ")
                    )
                }
            }
        })?;

        let canonical_entry = graph.graph[entry_idx].symbol_id.clone();
        let canonical_target = target_mutation_symbol.map(|s| {
            graph
                .resolve_symbol(s)
                .map(|idx| graph.graph[idx].symbol_id.clone())
                .unwrap_or_else(|| s.to_string())
        });

        let mut pruned_records = Vec::new();
        let mut pruned_set = HashSet::new();

        // Step 1: Forward BFS from Entry Gate to isolate active business corridor
        let mut active_corridor_nodes = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back((entry_idx, 0usize));
        active_corridor_nodes.insert(entry_idx);

        while let Some((curr_idx, depth)) = queue.pop_front() {
            if depth >= config.max_corridor_depth {
                continue;
            }

            for edge in graph.graph.edges_directed(curr_idx, Direction::Outgoing) {
                if !config.include_type_only_edges && edge.weight().kind == EdgeKind::ReferencesType
                {
                    continue;
                }

                let next_idx = edge.target();
                if active_corridor_nodes.contains(&next_idx) || pruned_set.contains(&next_idx) {
                    continue;
                }

                let target_sym = canonical_target.as_deref();
                let record = PruneEvaluator::evaluate(next_idx, graph, config, target_sym);
                if record.should_prune {
                    pruned_set.insert(next_idx);
                    pruned_records.push(record);
                    continue;
                }

                active_corridor_nodes.insert(next_idx);
                queue.push_back((next_idx, depth + 1));
            }
        }

        // Step 2: Determine ordered sequence of nodes based on intent
        let ordered_indices = match intent {
            SliceIntent::ReadFlow => {
                Self::order_for_reading(graph, entry_idx, &active_corridor_nodes)
            }
            SliceIntent::MutateContract => {
                let target_sym = target_mutation_symbol.ok_or_else(|| {
                    anyhow!("target_mutation_symbol is required when intent is MutateContract")
                })?;
                let target_idx = graph.resolve_symbol(target_sym).ok_or_else(|| {
                    anyhow!("Target mutation symbol '{}' not found in graph", target_sym)
                })?;
                active_corridor_nodes.insert(target_idx);
                Self::order_for_mutation(graph, target_idx, &active_corridor_nodes)
            }
        };

        // Step 3: Build Gates and calculate Blast Radius
        let plan_gates_set: HashSet<NodeIndex> = ordered_indices.iter().copied().collect();
        let mut gates = Vec::with_capacity(ordered_indices.len());
        for (i, &node_idx) in ordered_indices.iter().enumerate() {
            let node = graph.graph[node_idx].clone();
            let blast_radius = Self::compute_blast_radius(graph, node_idx, &plan_gates_set);

            let upstream_contracts = graph
                .graph
                .edges_directed(node_idx, Direction::Outgoing)
                .filter_map(|e| {
                    let target = &graph.graph[e.target()];
                    if target.role == NodeRole::ContractDefinition {
                        Some(target.symbol_id.clone())
                    } else {
                        None
                    }
                })
                .collect();

            let downstream_in_corridor = graph
                .graph
                .edges_directed(node_idx, Direction::Incoming)
                .filter_map(|e| {
                    let source_idx = e.source();
                    if active_corridor_nodes.contains(&source_idx) {
                        Some(graph.graph[source_idx].symbol_id.clone())
                    } else {
                        None
                    }
                })
                .collect();

            gates.push(CorridorGate {
                gate_index: i,
                status: if i == 0 {
                    GateStatus::Unlocked
                } else {
                    GateStatus::Locked
                },
                node,
                upstream_contracts,
                downstream_in_corridor,
                blast_radius,
            });
        }

        let hash_input = format!("{}:{:?}:{:?}", canonical_entry, intent, canonical_target);
        let corridor_hash = blake3::hash(hash_input.as_bytes()).to_hex();
        let corridor_id = format!("cor_{}", &corridor_hash[..8]);

        Ok(CorridorPlan {
            corridor_id,
            intent,
            entry_gate_symbol: canonical_entry,
            target_mutation_symbol: canonical_target,
            gates,
            pruned_nodes: pruned_records,
        })
    }

    fn order_for_reading(
        graph: &CodebaseGraph,
        entry_idx: NodeIndex,
        corridor_nodes: &HashSet<NodeIndex>,
    ) -> Vec<NodeIndex> {
        let sccs = kosaraju_scc(&graph.graph);
        let mut ordered = Vec::new();
        let mut visited = HashSet::new();

        ordered.push(entry_idx);
        visited.insert(entry_idx);

        for scc in sccs.into_iter().rev() {
            for idx in scc {
                if corridor_nodes.contains(&idx) && !visited.contains(&idx) {
                    visited.insert(idx);
                    ordered.push(idx);
                }
            }
        }
        ordered
    }

    fn order_for_mutation(
        graph: &CodebaseGraph,
        target_idx: NodeIndex,
        corridor_nodes: &HashSet<NodeIndex>,
    ) -> Vec<NodeIndex> {
        let mut distance_map: HashMap<NodeIndex, usize> = HashMap::new();
        let mut queue = VecDeque::new();

        queue.push_back((target_idx, 0usize));
        distance_map.insert(target_idx, 0);

        while let Some((curr, dist)) = queue.pop_front() {
            for edge in graph.graph.edges_directed(curr, Direction::Incoming) {
                let caller = edge.source();
                if corridor_nodes.contains(&caller) && !distance_map.contains_key(&caller) {
                    distance_map.insert(caller, dist + 1);
                    queue.push_back((caller, dist + 1));
                }
            }
        }

        let reachable: HashSet<NodeIndex> = distance_map.keys().copied().collect();
        if reachable.is_empty() {
            return vec![target_idx];
        }

        let (mut in_degrees, dependents) = build_mutation_dependency_graph(graph, &reachable);

        let mut ready: VecDeque<NodeIndex> = VecDeque::new();
        let mut initial_ready: Vec<NodeIndex> = in_degrees
            .iter()
            .filter(|&(_, &deg)| deg == 0)
            .map(|(&idx, _)| idx)
            .collect();

        initial_ready
            .sort_by(|&a, &b| compare_mutation_nodes(a, b, target_idx, &distance_map, graph));

        for idx in initial_ready {
            ready.push_back(idx);
        }

        let mut ordered = Vec::with_capacity(reachable.len());
        let mut visited = HashSet::new();

        while let Some(curr) = ready.pop_front() {
            if !visited.insert(curr) {
                continue;
            }
            ordered.push(curr);

            let mut newly_ready = advance_dependents(curr, &dependents, &mut in_degrees, &visited);
            newly_ready
                .sort_by(|&a, &b| compare_mutation_nodes(a, b, target_idx, &distance_map, graph));
            for idx in newly_ready {
                ready.push_back(idx);
            }
        }

        if ordered.len() < reachable.len() {
            let remaining: HashSet<NodeIndex> = reachable
                .into_iter()
                .filter(|idx| !visited.contains(idx))
                .collect();
            ordered.extend(order_cyclic_remainder(
                graph,
                target_idx,
                &distance_map,
                &remaining,
            ));
        }

        ordered
    }

    fn compute_blast_radius(
        graph: &CodebaseGraph,
        node_idx: NodeIndex,
        corridor_gates_set: &HashSet<NodeIndex>,
    ) -> BlastRadiusReport {
        let mut external_dependents = Vec::new();
        let mut has_ambiguous_dependents = false;

        for edge in graph.graph.edges_directed(node_idx, Direction::Incoming) {
            let caller_idx = edge.source();
            if corridor_gates_set.contains(&caller_idx) {
                continue;
            }
            let caller_node = &graph.graph[caller_idx];
            let edge_data = edge.weight();
            let confidence = if edge_data.is_dynamic_trace {
                EdgeConfidence::Ambiguous
            } else {
                edge_data.confidence
            };

            if confidence == EdgeConfidence::Ambiguous {
                has_ambiguous_dependents = true;
            }

            external_dependents.push(ExternalDependent {
                symbol_id: caller_node.symbol_id.clone(),
                file_path: caller_node.file_path.clone(),
                call_site_line: edge_data.call_site_line,
                edge_kind: edge_data.kind,
                confidence,
            });
        }

        let contagion_index = external_dependents.len();
        let risk_level = match contagion_index {
            0 => BlastRiskLevel::SafeInternal,
            1..=3 => BlastRiskLevel::Moderate,
            _ => BlastRiskLevel::HighContagion,
        };

        BlastRadiusReport {
            contagion_index,
            risk_level,
            external_dependents,
            has_ambiguous_dependents,
            co_changed_files: Vec::new(),
        }
    }
}

fn compare_mutation_nodes(
    a: NodeIndex,
    b: NodeIndex,
    target_idx: NodeIndex,
    distance_map: &HashMap<NodeIndex, usize>,
    graph: &CodebaseGraph,
) -> std::cmp::Ordering {
    let is_target_a = a == target_idx;
    let is_target_b = b == target_idx;
    if is_target_a != is_target_b {
        return if is_target_a {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        };
    }
    let dist_a = distance_map.get(&a).copied().unwrap_or(usize::MAX);
    let dist_b = distance_map.get(&b).copied().unwrap_or(usize::MAX);
    dist_a
        .cmp(&dist_b)
        .then_with(|| graph.graph[a].symbol_id.cmp(&graph.graph[b].symbol_id))
}

// Kahn leftovers sit in or downstream of cycles: condense their SCCs, order the
// condensation DAG dependency-first, and sort members canonically within each SCC.
fn order_cyclic_remainder(
    graph: &CodebaseGraph,
    target_idx: NodeIndex,
    distance_map: &HashMap<NodeIndex, usize>,
    remaining: &HashSet<NodeIndex>,
) -> Vec<NodeIndex> {
    let by_node = |a: &NodeIndex, b: &NodeIndex| {
        compare_mutation_nodes(*a, *b, target_idx, distance_map, graph)
    };

    let mut component_of: HashMap<NodeIndex, usize> = HashMap::new();
    let mut components: Vec<Vec<NodeIndex>> = Vec::new();
    for scc in kosaraju_scc(&graph.graph) {
        let mut members: Vec<NodeIndex> = scc
            .into_iter()
            .filter(|idx| remaining.contains(idx))
            .collect();
        if members.is_empty() {
            continue;
        }
        members.sort_by(by_node);
        let id = components.len();
        for &member in &members {
            component_of.insert(member, id);
        }
        components.push(members);
    }

    // Edge u -> v across components means v's component is mutated before u's.
    let mut in_degrees: HashMap<usize, usize> = HashMap::new();
    let mut dependents: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut seen_pairs: HashSet<(usize, usize)> = HashSet::new();
    for &u in remaining {
        for edge in graph.graph.edges_directed(u, Direction::Outgoing) {
            let v = edge.target();
            let (Some(&cu), Some(&cv)) = (component_of.get(&u), component_of.get(&v)) else {
                continue;
            };
            if cu != cv && seen_pairs.insert((cv, cu)) {
                dependents.entry(cv).or_default().push(cu);
                *in_degrees.entry(cu).or_insert(0) += 1;
            }
        }
    }

    // A component's sort key is its canonically first member, so ready-set ties are stable.
    let by_component = |a: &usize, b: &usize| by_node(&components[*a][0], &components[*b][0]);

    let mut ready: Vec<usize> = (0..components.len())
        .filter(|id| in_degrees.get(id).copied().unwrap_or(0) == 0)
        .collect();
    ready.sort_by(by_component);

    let mut ordered = Vec::with_capacity(remaining.len());
    while let Some(curr) = ready.first().copied() {
        ready.remove(0);
        ordered.extend(components[curr].iter().copied());
        let mut newly_ready = Vec::new();
        if let Some(deps) = dependents.get(&curr) {
            for &dep in deps {
                let deg = in_degrees.entry(dep).or_insert(0);
                *deg = deg.saturating_sub(1);
                if *deg == 0 {
                    newly_ready.push(dep);
                }
            }
        }
        newly_ready.sort_by(by_component);
        ready.extend(newly_ready);
        ready.sort_by(by_component);
    }

    ordered
}

fn advance_dependents(
    curr: NodeIndex,
    dependents: &HashMap<NodeIndex, Vec<NodeIndex>>,
    in_degrees: &mut HashMap<NodeIndex, usize>,
    visited: &HashSet<NodeIndex>,
) -> Vec<NodeIndex> {
    let mut newly_ready = Vec::new();
    let Some(deps) = dependents.get(&curr) else {
        return newly_ready;
    };
    for &dep in deps {
        let Some(deg) = in_degrees.get_mut(&dep) else {
            continue;
        };
        *deg = deg.saturating_sub(1);
        if *deg == 0 && !visited.contains(&dep) {
            newly_ready.push(dep);
        }
    }
    newly_ready
}

fn build_mutation_dependency_graph(
    graph: &CodebaseGraph,
    reachable: &HashSet<NodeIndex>,
) -> (
    HashMap<NodeIndex, usize>,
    HashMap<NodeIndex, Vec<NodeIndex>>,
) {
    let mut in_degrees = HashMap::new();
    let mut dependents: HashMap<NodeIndex, Vec<NodeIndex>> = HashMap::new();

    for &u in reachable {
        in_degrees.insert(u, 0);
        for edge in graph.graph.edges_directed(u, Direction::Outgoing) {
            let v = edge.target();
            if reachable.contains(&v) && u != v {
                dependents.entry(v).or_default().push(u);
                *in_degrees.entry(u).or_insert(0) += 1;
            }
        }
    }
    (in_degrees, dependents)
}
