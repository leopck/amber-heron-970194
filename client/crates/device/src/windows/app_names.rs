//! Finding the app an agent named among the apps of the Start menu.

/// How well an app's name fits what the agent asked for; a larger value is a better fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// A word of the name starts with the request: "code" for "Visual Studio Code".
    WordStart,
    /// The name starts with the request: "word" for "Word 2016".
    Prefix,
    Exact,
}

fn fit(name: &str, wanted: &str) -> Option<Fit> {
    let name = name.to_lowercase();
    if name == wanted {
        Some(Fit::Exact)
    } else if name.starts_with(wanted) {
        Some(Fit::Prefix)
    } else if name.contains(&format!(" {wanted}")) {
        Some(Fit::WordStart)
    } else {
        None
    }
}

/// The index in `names` of the app that best fits `wanted`, ignoring case; among equally good fits the shortest name
/// wins, so "Paint" beats "Paint 3D". `None` when nothing fits or `wanted` is blank.
pub fn best_app<'a>(wanted: &str, names: impl IntoIterator<Item = &'a str>) -> Option<usize> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    names
        .into_iter()
        .enumerate()
        .filter_map(|(index, name)| {
            fit(name, &wanted)
                .map(|fit| (fit, std::cmp::Reverse(name.len()), std::cmp::Reverse(index)))
        })
        .max()
        .map(|(_, _, std::cmp::Reverse(index))| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPS: [&str; 7] = [
        "Paint 3D",
        "Paint",
        "Google Chrome",
        "Visual Studio Code",
        "Notepad",
        "Calculator",
        "Word",
    ];

    #[test]
    fn an_exact_name_wins_regardless_of_case() {
        assert_eq!(best_app("NOTEPAD", APPS), Some(4));
        assert_eq!(best_app("word", APPS), Some(6));
    }

    #[test]
    fn the_shortest_of_several_prefix_matches_wins() {
        assert_eq!(best_app("pai", APPS), Some(1));
    }

    #[test]
    fn a_word_inside_the_name_is_found() {
        assert_eq!(best_app("chrome", APPS), Some(2));
        assert_eq!(best_app("code", APPS), Some(3));
        assert_eq!(best_app("studio code", APPS), Some(3));
    }

    #[test]
    fn blank_or_unknown_names_find_nothing() {
        assert_eq!(best_app("  ", APPS), None);
        assert_eq!(best_app("photoshop", APPS), None);
        assert_eq!(best_app("ome", APPS), None);
    }

    #[test]
    fn equal_names_resolve_to_the_first_one() {
        assert_eq!(best_app("notepad", ["Notepad", "Notepad"]), Some(0));
    }
}
