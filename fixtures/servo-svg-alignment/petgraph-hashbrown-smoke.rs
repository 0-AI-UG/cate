#[cfg(test)]
mod tests {
    use petgraph::algo::{dijkstra, tarjan_scc};
    use petgraph::stable_graph::StableGraph;
    use petgraph::visit::{DfsPostOrder, Reversed};

    #[test]
    fn audio_graph_orders_inputs_and_marks_cycles_after_rewiring() {
        let mut graph = StableGraph::new();
        let source = graph.add_node("source");
        let effect = graph.add_node("effect");
        let destination = graph.add_node("destination");
        graph.add_edge(source, effect, 2);
        graph.add_edge(effect, destination, 3);
        let feedback = graph.add_edge(effect, source, 1);

        let mut cyclic = tarjan_scc(&graph)
            .into_iter()
            .find(|component| component.len() > 1)
            .unwrap();
        cyclic.sort_unstable();
        assert_eq!(cyclic, [source, effect]);
        graph.remove_edge(feedback).unwrap();
        assert!(
            tarjan_scc(&graph)
                .iter()
                .all(|component| component.len() == 1)
        );

        let reversed = Reversed(&graph);
        let mut visit = DfsPostOrder::empty(reversed);
        visit.move_to(destination);
        assert_eq!(visit.next(reversed), Some(source));
        assert_eq!(visit.next(reversed), Some(effect));
        assert_eq!(visit.next(reversed), Some(destination));
        assert_eq!(visit.next(reversed), None);

        let distances: hashbrown::HashMap<_, _> =
            dijkstra(&graph, source, None, |edge| *edge.weight())
                .into_iter()
                .collect();
        assert_eq!(
            distances,
            hashbrown::HashMap::from([(source, 0), (effect, 2), (destination, 5)])
        );
    }
}
