//! PP-DocLayoutV4 D²RO decoding. Successor edges constrain local order;
//! pairwise precedence scores rank disconnected groups and resolve ties.
use std::collections::VecDeque;

pub(super) fn decode(queries: &[usize], rel: &[f32], next: &[f32], stride: usize) -> Vec<usize> {
    let n = queries.len();
    let mut edges = vec![Vec::new(); n];
    let mut votes = vec![0.; n];
    let mut score = vec![vec![0.; n]; n];
    for (i, &qi) in queries.iter().enumerate() {
        for (j, &qj) in queries.iter().enumerate() {
            if i == j {
                continue;
            }
            let index = qi * stride + qj;
            if next[index] > 0. {
                edges[i].push((j, next[index]));
            }
            score[i][j] = 1. / (1. + (-rel[index]).exp());
            votes[j] += score[i][j];
        }
    }
    while let Some((u, v)) = weakest_cycle_edge(&edges) {
        edges[u].retain(|&(j, _)| j != v);
    }
    let mut adjacent = vec![vec![]; n];
    let mut indegree = vec![0usize; n];
    for (i, row) in edges.iter().enumerate() {
        for &(j, _) in row {
            adjacent[i].push(j);
            adjacent[j].push(i);
            indegree[j] += 1;
        }
    }
    let mut seen = vec![false; n];
    let mut groups = Vec::new();
    for start in 0..n {
        if seen[start] {
            continue;
        }
        let mut queue = VecDeque::from([start]);
        let mut group = Vec::new();
        seen[start] = true;
        while let Some(i) = queue.pop_front() {
            group.push(i);
            for &v in &adjacent[i] {
                if !seen[v] {
                    seen[v] = true;
                    queue.push_back(v);
                }
            }
        }
        let average = group.iter().map(|&i| votes[i]).sum::<f32>() / group.len() as f32;
        groups.push((average, group));
    }
    groups.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut result = Vec::with_capacity(n);
    for (_, group) in groups {
        let mut ready: Vec<_> = group.into_iter().filter(|&i| indegree[i] == 0).collect();
        while !ready.is_empty() {
            let mut pick = 0;
            let mut best = -1.;
            for (k, &i) in ready.iter().enumerate() {
                let v = ready.iter().map(|&j| score[i][j]).sum::<f32>();
                if v > best || (v == best && i < ready[pick]) {
                    pick = k;
                    best = v;
                }
            }
            let i = ready.swap_remove(pick);
            result.push(i);
            for &(j, _) in &edges[i] {
                indegree[j] -= 1;
                if indegree[j] == 0 {
                    ready.push(j);
                }
            }
        }
    }
    result
}

fn weakest_cycle_edge(edges: &[Vec<(usize, f32)>]) -> Option<(usize, usize)> {
    fn visit(
        node: usize,
        edges: &[Vec<(usize, f32)>],
        state: &mut [u8],
        path: &mut Vec<(usize, usize, f32)>,
    ) -> Option<(usize, usize)> {
        state[node] = 1;
        for &(to, weight) in &edges[node] {
            if state[to] == 1 {
                let mut min = (node, to, weight);
                for &step in path.iter().rev() {
                    if step.2 < min.2 {
                        min = step;
                    }
                    if step.0 == to {
                        break;
                    }
                }
                return Some((min.0, min.1));
            }
            if state[to] == 0 {
                path.push((node, to, weight));
                if let Some(found) = visit(to, edges, state, path) {
                    return Some(found);
                }
                path.pop();
            }
        }
        state[node] = 2;
        None
    }
    let mut state = vec![0; edges.len()];
    let mut path = Vec::new();
    for i in 0..edges.len() {
        if state[i] == 0
            && let Some(edge) = visit(i, edges, &mut state, &mut path)
        {
            return Some(edge);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranks_components_and_resolves_cycles() {
        let mut rel = vec![0.; 16];
        let mut next = vec![0.; 16];
        for i in 0..3 {
            rel[12 + i] = 9.;
            rel[4 * i + 3] = -9.;
        }
        next[1] = 4.;
        next[6] = 2.;
        next[8] = 0.1;
        assert_eq!(decode(&[0, 1, 2, 3], &rel, &next, 4), [3, 0, 1, 2]);
    }
    #[test]
    fn respects_mapped_queries() {
        let mut next = [0.; 25];
        next[4 * 5 + 2] = 2.;
        assert_eq!(decode(&[2, 4], &[0.; 25], &next, 5), [1, 0]);
        assert!(decode(&[], &[], &[], 0).is_empty());
    }
}
