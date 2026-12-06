//! Es soll immer nur ein VolMix laufen: Welche anderen Kopien müssen weichen?

/// Gibt die PIDs der Kopien zurück, die beendet werden sollen: alle, die vor uns
/// gestartet wurden (oder deren Startzeit unbekannt ist). Eine neuere Kopie bleibt,
/// sie beendet dann uns. Startzeiten in Sekunden, beliebiger gemeinsamer Bezugspunkt.
pub fn older_instances(me: i32, my_launch: Option<f64>, others: &[(i32, Option<f64>)]) -> Vec<i32> {
    others
        .iter()
        .filter(|(pid, _)| *pid != me && *pid > 0)
        .filter(|(_, launch)| match (my_launch, launch) {
            (Some(mine), Some(theirs)) => theirs <= &mine,
            _ => true,
        })
        .map(|(pid, _)| *pid)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_wins() {
        let others = [(10, Some(100.0)), (11, Some(300.0)), (12, None), (42, Some(1.0)), (0, Some(1.0))];
        assert_eq!(older_instances(42, Some(200.0), &others), vec![10, 12]);
        // Eigene Startzeit unbekannt: lieber alle anderen beenden.
        assert_eq!(older_instances(42, None, &others), vec![10, 11, 12]);
        assert!(older_instances(42, Some(5.0), &[]).is_empty());
    }
}
