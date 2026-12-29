use kratos_protocol::{Effort, OfferedModel};

const EFFORT_ENDINGS: [(&str, &str, Effort); 4] = [
    ("-low", " (Low)", Effort::Low),
    ("-medium", " (Medium)", Effort::Medium),
    ("-high", " (High)", Effort::High),
    ("-xhigh", " (XHigh)", Effort::Xhigh),
];

pub(super) fn offered(answer: &str) -> Vec<OfferedModel> {
    let mut models: Vec<OfferedModel> = Vec::new();
    for (id, label) in answer
        .lines()
        .filter_map(|line| line.trim().split_once('\t'))
    {
        let (id, name, effort) = without_effort(id, label);
        match models.iter_mut().find(|model| model.id == id) {
            Some(model) => model.efforts.extend(effort),
            None => models.push(OfferedModel {
                id: id.to_owned(),
                name: name.to_owned(),
                efforts: effort.into_iter().collect(),
            }),
        }
    }
    models
}

fn without_effort<'a>(id: &'a str, label: &'a str) -> (&'a str, &'a str, Option<Effort>) {
    EFFORT_ENDINGS
        .into_iter()
        .find_map(|(id_ending, label_ending, effort)| {
            let id = id.strip_suffix(id_ending)?;
            let label = label.strip_suffix(label_ending)?;
            Some((id, label, Some(effort)))
        })
        .unwrap_or((id, label, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_levels_of_one_model_become_one_model_with_those_levels() {
        let answer = "gemini-4-neon-low\tNeon (Low)\ngemini-4-neon-high\tNeon (High)\n\
                      claude-sonnet-5-5\tClaude Sonnet 5.5\nnot a model\n";
        let model = |id: &str, name: &str, efforts: &[Effort]| OfferedModel {
            id: id.to_owned(),
            name: name.to_owned(),
            efforts: efforts.to_vec(),
        };
        assert_eq!(
            offered(answer),
            [
                model("gemini-4-neon", "Neon", &[Effort::Low, Effort::High]),
                model("claude-sonnet-5-5", "Claude Sonnet 5.5", &[]),
            ]
        );
    }
}
