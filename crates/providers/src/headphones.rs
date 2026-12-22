//! Measured corrections of headphones from the AutoEq project.
use super::{INVALID, Server, bytes, send};
use percent_encoding::percent_decode_str;

const RESULTS: &str = "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results";

#[derive(Clone, Debug, PartialEq)]
pub struct Headphone {
    pub name: String,
    /// Who measured it, and how.
    pub source: String,
    path: String,
}

fn fetch(server: &Server, path: &str) -> Result<Vec<u8>, String> {
    let request =
        (server.client.get(server.url(path))).header(reqwest::header::USER_AGENT, "FerroDeck");
    bytes(send(request)?)
}

/// The list of all headphones, the same for every search.
pub fn headphone_index() -> Result<Vec<u8>, String> {
    fetch(&Server::new(RESULTS)?, "INDEX.md")
}

/// Headphones in the list with all words of the query. Those that start with it come first.
pub fn find_headphones(index: &str, query: &str) -> Vec<Headphone> {
    const MOST: usize = 60;
    let query = query.trim().to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<_> = index
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.strip_prefix("- [")?.split_once("](./")?;
            let (path, source) = rest.rsplit_once(") by ")?;
            let low = name.to_lowercase();
            words.iter().all(|w| low.contains(w)).then(|| Headphone {
                name: name.into(),
                source: source.into(),
                path: path.into(),
            })
        })
        .collect();
    found.sort_by_key(|h| (!h.name.to_lowercase().starts_with(&query), h.name.len()));
    found.truncate(MOST);
    found
}

impl Headphone {
    /// Its filters in the text format of Equalizer APO.
    pub fn correction(&self) -> Result<String, String> {
        self.load(&Server::new(RESULTS)?)
    }

    fn load(&self, server: &Server) -> Result<String, String> {
        let plain = percent_decode_str(&self.path)
            .decode_utf8()
            .map_err(|_| INVALID)?;
        if plain.split('/').any(|part| part.is_empty() || part == "..") {
            return Err(INVALID.into());
        }
        let file = self.path.rsplit('/').next().unwrap_or_default();
        let text = fetch(server, &format!("{}/{file}%20ParametricEQ.txt", self.path))?;
        String::from_utf8(text).map_err(|_| INVALID.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    #[test]
    fn a_headphone_leads_to_its_filters() {
        let index = "# Index\n- [Koss HD 650 copy](./a/over-ear/Koss) by b\n\
                     - [Sennheiser HD 650 (2019)](./a/over-ear/Sennheiser%20HD%20650%20(2019)) by b\n\
                     - [Sennheiser HD 650](./a/over-ear/Sennheiser%20HD%20650) by b on c\n\
                     - [Trap](./../x) by b\n";
        assert!(find_headphones(index, "  ").is_empty());
        assert!(find_headphones(index, "hd 999").is_empty());
        let found = find_headphones(index, "Sennheiser 650");
        assert_eq!(found[0].name, "Sennheiser HD 650");
        assert_eq!((found.len(), &*found[0].source), (2, "b on c"));
        let (base, worker) = mock(vec![("text/plain", "one"), ("text/plain", "two")]);
        let server = Server::new(&base).unwrap();
        assert_eq!(found[0].load(&server).unwrap(), "one");
        assert_eq!(found[1].load(&server).unwrap(), "two");
        assert!(find_headphones(index, "trap")[0].load(&server).is_err());
        let requests = worker.join().unwrap();
        let file = "/a/over-ear/Sennheiser%20HD%20650/Sennheiser%20HD%20650%20ParametricEQ.txt ";
        assert!(requests[0].contains(file), "{}", requests[0]);
        assert!(requests[1].contains("650%20(2019)%20ParametricEQ.txt "));
    }
}
