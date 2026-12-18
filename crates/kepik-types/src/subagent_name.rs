// Keep all 32 legacy first names reserved. Older journals carry the original
// display names, including numbered variants. Fresh names can join those teams
// without claiming a previously assigned identity.
#[rustfmt::skip]
const GIVEN: [[&str; 8]; 16] = [
    ["Anouk", "Ari", "Aïcha", "Abel", "Alma", "Aziz", "Aksel", "Asha"],
    ["Béa", "Boris", "Binta", "Ben", "Bonnie", "Bryn", "Basma", "Bastien"],
    ["Celeste", "Côme", "Clara", "Cyrus", "Chiara", "Célian", "Carmen", "Chao"],
    ["Dina", "Dorian", "Dune", "Denis", "Dalia", "Diego", "Dara", "Denzel"],
    ["Eden", "Eli", "Esther", "Ezra", "Elsa", "Émile", "Erin", "Enzo"],
    ["Faye", "Félix", "Farah", "Fabio", "Flora", "Faris", "Frida", "Flynn"],
    ["Gwen", "Gabin", "Gisèle", "Gus", "Giulia", "Goran", "Gemma", "Gaël"],
    ["Hana", "Hector", "Hazel", "Hiro", "Hiba", "Henri", "Heidi", "Hasan"],
    ["Inès", "Ilan", "Isla", "Idris", "Ivy", "Iker", "Ilona", "Igor"],
    ["June", "Jamal", "Jade", "Joël", "Juno", "Jasper", "Joy", "Jonas"],
    ["Kaori", "Karim", "Katya", "Kai", "Kenzo", "Kelly", "Kendall", "Kofi"],
    ["Léonie", "Léo", "Luz", "Levi", "Lila", "Loïc", "Luna", "Liam"],
    ["Maya", "Milo", "Mara", "Malik", "Maeva", "Marius", "Mei", "Matteo"],
    ["Naomi", "Nils", "Noor", "Nino", "Nadia", "Nolan", "Neve", "Nabil"],
    ["Romy", "Ravi", "Ruby", "Rafa", "Rita", "Ronan", "Rina", "Rayan"],
    ["Sofia", "Samir", "Suki", "Silas", "Selma", "Saul", "Sacha", "Simon"],
];

const FAMILY: [&str; 64] = [
    "Vega", "Sato", "Martin", "Costa", "Rossi", "Lee", "Reed", "Kim", "Khan", "Cruz", "Morel",
    "Brun", "Reyes", "Lin", "Vidal", "Diallo", "Chen", "Roy", "Silva", "Ford", "Singh", "Ito",
    "Stone", "Ferri", "Diaz", "Park", "Malone", "Rao", "Gray", "Lopez", "Petit", "Blake", "Kato",
    "Tate", "Mori", "Laurent", "Tran", "Neri", "Young", "Nair", "Fox", "Roux", "Ali", "Baker",
    "Dumas", "Cohen", "Wong", "Wells", "Shah", "Lane", "Santos", "Ono", "Font", "Reid", "Garcia",
    "Patel", "Dahl", "Tan", "Meyer", "Cole", "Mehta", "Gallo", "Soler", "Liu",
];

/// Stable display name for a parent's zero-based spawn ordinal. Only handles
/// route messages. Keep the table order stable for replay without a saved name.
pub fn subagent_name(parent: &str, ordinal: usize) -> String {
    let seed = parent.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    let count = GIVEN.len() * GIVEN[0].len();
    let seat = ordinal % count;
    // Odd strides permute power-of-two tables. A small team gets different
    // initials, and every given name appears once before any is reused.
    let row = (seat * ((seed as usize & 15) | 1) + ((seed >> 4) as usize & 15)) % GIVEN.len();
    let round = seat / GIVEN.len();
    let shift = ((seed >> (8 + 3 * row)) & 7) as usize;
    let mut name = GIVEN[row][(round + shift) % GIVEN[row].len()].to_owned();

    // Bijective numeration makes even the final family name significant.
    // Offset by seat so siblings in a later round get different surnames.
    let mut cycle = ordinal / count;
    let mut offset = (seed >> 56) as usize + seat * 19;
    let mut radix = FAMILY.len();
    let mut separator = ' ';
    while cycle != 0 {
        cycle -= 1;
        let index = (offset + cycle % radix) % FAMILY.len();
        name.push(separator);
        name.push_str(FAMILY[index]);
        cycle /= radix;
        // A compound surname cannot repeat the part immediately before it.
        radix = FAMILY.len() - 1;
        offset = index + 1;
        separator = '-';
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn short_names_are_distinct_and_can_join_legacy_teams() {
        let retired = "Alba Basil Cora Dario Esme Finn Gaia Hugo Iris Jules Kira Luca Mina Noah Olive Pavel Quinn Rosa Soren Tara Uma Vera Wyatt Xena Yara Zeno Ada Bruno Cleo Dante Elio Freya";
        for parent in ["team", "", "équipe", "session-414"] {
            let names: Vec<_> = (0..128).map(|i| subagent_name(parent, i)).collect();
            assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), names.len());
            assert!(names
                .iter()
                .all(|n| !retired.split_whitespace().any(|old| old == n)));
            for team in names.chunks(16) {
                assert_eq!(
                    team.iter()
                        .map(|n| n.chars().next())
                        .collect::<BTreeSet<_>>()
                        .len(),
                    16
                );
            }
        }
        assert_ne!(subagent_name("team", 0), subagent_name("other", 0));
    }

    #[test]
    fn names_stay_unique_across_surnames_compounds_and_large_ordinals() {
        let mut seen = BTreeSet::new();
        for n in (0..20_000).chain(usize::MAX - 1000..=usize::MAX) {
            let name = subagent_name("team", n);
            assert_eq!(name, subagent_name("team", n));
            assert!(name
                .chars()
                .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-')));
            assert!(seen.insert(name));
        }
        assert!(subagent_name("team", 128).contains(' '));
        assert!(subagent_name("team", 128 * 65).contains('-'));
    }
}
