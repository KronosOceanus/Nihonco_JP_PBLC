//! Internal evidence shared by the local audio engines and the chat formatter.

use std::ops::Range;

#[derive(Debug)]
pub struct TimedBoundary {
    pub byte: usize,
    pub sample: i64,
}

#[derive(Debug)]
pub struct SegmentPauses {
    pub segment: usize,
    pub anchors: Vec<TimedBoundary>,
    pub valleys: Vec<Range<usize>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SyntaxStrength {
    Predicate,
    Connective,
}

#[derive(Debug)]
pub struct SyntaxBoundary {
    pub byte: usize,
    pub morpheme: usize,
    pub strength: SyntaxStrength,
}

#[derive(Clone, Copy)]
struct Match<'a> {
    valley: usize,
    boundary: &'a SyntaxBoundary,
}

// Check both degrees of the match before applying uniqueness.
fn align<'a>(
    pauses: &SegmentPauses,
    syntax: &'a [SyntaxBoundary],
    locked: &[Match<'_>],
) -> Vec<Match<'a>> {
    const WINDOW: i64 = 16_000;
    let timed: Vec<_> = syntax
        .iter()
        .filter_map(|cut| {
            let index = pauses
                .anchors
                .binary_search_by_key(&cut.byte, |a| a.byte)
                .ok()?;
            Some((pauses.anchors[index].sample, cut))
        })
        .collect();
    if !timed
        .windows(2)
        .all(|pair| pair[0].0 <= pair[1].0 && pair[0].1.byte < pair[1].1.byte)
    {
        return Vec::new();
    }
    let mut valley_matches = Vec::with_capacity(pauses.valleys.len());
    let mut boundary_matches = vec![0; timed.len()];
    for (index, valley) in pauses.valleys.iter().enumerate() {
        if locked.iter().any(|hit| hit.valley == index) {
            continue;
        }
        let center = valley.start as i64 + (valley.end - valley.start) as i64 / 2;
        let start = timed.partition_point(|(sample, _)| *sample < center - WINDOW);
        let end = timed.partition_point(|(sample, _)| *sample <= center + WINDOW);
        for count in &mut boundary_matches[start..end] {
            *count += 1;
        }
        if start != end {
            valley_matches.push((index, start..end));
        }
    }
    // Both evidence lists are in source order. Neighboring windows overlap
    // whenever a boundary has competing valleys, including the crossing case.
    valley_matches
        .into_iter()
        .filter(|(_, range)| range.len() == 1 && boundary_matches[range.start] == 1)
        .map(|(valley, range)| Match {
            valley,
            boundary: timed[range.start].1,
        })
        .collect()
}

fn spaced<'a>(matches: &[Match<'a>]) -> Vec<Match<'a>> {
    matches
        .iter()
        .copied()
        .filter(|item| {
            // Compare every neighbor before keeping any, so ties are symmetric.
            !matches.iter().any(|other| {
                let item = item.boundary;
                let other = other.boundary;
                item.byte != other.byte
                    && item.morpheme.abs_diff(other.morpheme) < 4
                    && item.strength <= other.strength
            })
        })
        .collect()
}

pub(crate) fn select(
    pauses: &SegmentPauses,
    syntax: &[SyntaxBoundary],
    model_boundaries: impl FnOnce() -> Vec<SyntaxBoundary>,
) -> (Vec<usize>, usize, usize) {
    let locked = spaced(&align(pauses, syntax, &[]));
    let mut model_hits = Vec::new();
    if locked.len() < pauses.valleys.len() && !pauses.anchors.is_empty() {
        let mut proposals = model_boundaries();
        proposals.sort_unstable_by_key(|cut| cut.byte);
        proposals.dedup_by_key(|cut| cut.byte);
        proposals.retain(|cut| !locked.iter().any(|hit| hit.boundary.byte == cut.byte));
        let mut aligned = align(pauses, &proposals, &locked);
        aligned.retain(|hit| {
            locked.iter().all(|old| {
                old.valley.cmp(&hit.valley) == old.boundary.byte.cmp(&hit.boundary.byte)
                    && old.boundary.morpheme.abs_diff(hit.boundary.morpheme) >= 4
            })
        });
        model_hits.extend(spaced(&aligned).into_iter().map(|hit| hit.boundary.byte));
    }
    let mut cuts: Vec<_> = locked.iter().map(|hit| hit.boundary.byte).collect();
    cuts.extend(model_hits.iter().copied());
    cuts.sort_unstable();
    (cuts, locked.len(), model_hits.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aligned(valleys: &[i64], cuts: &[(i64, usize, SyntaxStrength)]) -> Vec<usize> {
        let pauses = SegmentPauses {
            segment: 0,
            anchors: cuts
                .iter()
                .enumerate()
                .map(|(i, cut)| TimedBoundary {
                    byte: 3 * (i + 1),
                    sample: cut.0 * 16,
                })
                .collect(),
            valleys: valleys
                .iter()
                .map(|&ms| (ms as usize - 160) * 16..(ms as usize + 160) * 16)
                .collect(),
        };
        let syntax: Vec<_> = cuts
            .iter()
            .enumerate()
            .map(|(i, cut)| SyntaxBoundary {
                byte: 3 * (i + 1),
                morpheme: cut.1,
                strength: cut.2,
            })
            .collect();
        select(&pauses, &syntax, Vec::new).0
    }

    #[test]
    fn signed_alignment_rejects_ambiguity_and_out_of_window_matches() {
        use SyntaxStrength::Predicate as P;
        for (valley, anchor) in [
            (5330, 4500),
            (5480, 4760),
            (3700, 4500),
            (4500, 4500),
            (5500, 4500),
        ] {
            assert_eq!(aligned(&[valley], &[(anchor, 1, P)]), [3]);
        }
        assert!(aligned(&[], &[(4120, 1, P)]).is_empty());
        assert!(aligned(&[5501], &[(4500, 1, P)]).is_empty());
        assert!(aligned(&[5330], &[(4500, 1, P), (5300, 6, P)]).is_empty());
        assert!(aligned(&[3500, 5200], &[(4500, 1, P)]).is_empty());
        assert!(aligned(&[2000, 6200], &[(6200, 1, P), (2000, 6, P)]).is_empty());
    }

    #[test]
    fn model_only_fills_remaining_valleys_and_keeps_locked_spacing() {
        use SyntaxStrength::{Connective, Predicate};
        let pauses = SegmentPauses {
            segment: 0,
            anchors: [(3, 32_000), (6, 34_000), (9, 70_000), (12, 105_000)]
                .into_iter()
                .map(|(byte, sample)| TimedBoundary { byte, sample })
                .collect(),
            valleys: vec![29_440..34_560, 67_440..72_560, 102_440..107_560],
        };
        let syntax = [SyntaxBoundary {
            byte: 3,
            morpheme: 2,
            strength: Connective,
        }];
        let proposals = || {
            [(3, 2), (6, 3), (9, 5), (12, 9)]
                .into_iter()
                .map(|(byte, morpheme)| SyntaxBoundary {
                    byte,
                    morpheme,
                    strength: Predicate,
                })
                .collect()
        };
        assert_eq!(select(&pauses, &syntax, proposals), (vec![3, 12], 1, 1));

        let no_valleys = SegmentPauses {
            valleys: Vec::new(),
            ..pauses
        };
        assert_eq!(
            select(&no_valleys, &[], || panic!("model must not run")),
            (vec![], 0, 0)
        );
    }

    #[test]
    fn nearby_commas_keep_stronger_only_and_ties_are_symmetric() {
        use SyntaxStrength::{Connective as C, Predicate as P};
        assert_eq!(aligned(&[2000, 6200], &[(2000, 1, P), (6200, 4, C)]), [6]);
        assert!(aligned(&[2000, 6200], &[(2000, 1, C), (6200, 4, C)]).is_empty());
        assert_eq!(
            aligned(&[2000, 6200], &[(2000, 1, P), (6200, 5, P)]),
            [3, 6]
        );
    }
}
