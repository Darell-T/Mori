use kratos_protocol::{Todo, TodoStatus};
use serde_json::Value;

#[derive(Default)]
pub(super) struct TodoList {
    tasks: Vec<(String, Todo)>,
}

impl TodoList {
    pub(super) fn learn(
        &mut self,
        tool_name: &str,
        input: &Value,
        response: &Value,
    ) -> Option<Vec<Todo>> {
        match tool_name {
            "TodoWrite" => self.replace(input)?,
            "TaskCreate" => self.create(input, response)?,
            "TaskUpdate" => self.update(input)?,
            _ => return None,
        }
        Some(self.tasks.iter().map(|(_, todo)| todo.clone()).collect())
    }

    fn replace(&mut self, input: &Value) -> Option<()> {
        let todos = input["todos"].as_array()?.iter();
        self.tasks = todos
            .filter_map(|todo| {
                let text = todo["content"].as_str()?.to_owned();
                let status = status_named(todo["status"].as_str()?)?;
                Some((String::new(), Todo { text, status }))
            })
            .collect();
        Some(())
    }

    fn create(&mut self, input: &Value, response: &Value) -> Option<()> {
        let id = response["task"]["id"].as_str()?.to_owned();
        let text = input["subject"].as_str()?.to_owned();
        let is_over = |(_, todo): &(String, Todo)| todo.status == TodoStatus::Completed;
        if self.tasks.iter().all(is_over) {
            self.tasks.clear();
        }
        let status = TodoStatus::Pending;
        self.tasks.push((id, Todo { text, status }));
        Some(())
    }

    fn update(&mut self, input: &Value) -> Option<()> {
        let id = input["taskId"].as_str()?;
        let at = self.tasks.iter().position(|(known, _)| known == id)?;
        if input["status"] == "deleted" {
            self.tasks.remove(at);
            return Some(());
        }
        let (_, todo) = &mut self.tasks[at];
        if let Some(status) = input["status"].as_str().and_then(status_named) {
            todo.status = status;
        }
        if let Some(subject) = input["subject"].as_str() {
            subject.clone_into(&mut todo.text);
        }
        Some(())
    }
}

fn status_named(name: &str) -> Option<TodoStatus> {
    Some(match name {
        "pending" => TodoStatus::Pending,
        "in_progress" => TodoStatus::InProgress,
        "completed" => TodoStatus::Completed,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn created(list: &mut TodoList, id: &str, subject: &str) -> Option<Vec<Todo>> {
        list.learn(
            "TaskCreate",
            &json!({ "subject": subject, "description": "More about it" }),
            &json!({ "task": { "id": id, "subject": subject } }),
        )
    }

    fn moved(list: &mut TodoList, id: &str, status: &str) -> Option<Vec<Todo>> {
        let input = json!({ "taskId": id, "status": status });
        list.learn("TaskUpdate", &input, &json!({ "success": true }))
    }

    fn statuses(todos: Option<Vec<Todo>>) -> Vec<(String, TodoStatus)> {
        let todos = todos.expect("a list");
        todos.into_iter().map(|t| (t.text, t.status)).collect()
    }

    #[test]
    fn tasks_made_one_by_one_become_a_list_that_follows_their_progress() {
        let mut list = TodoList::default();
        created(&mut list, "1", "Read it");
        created(&mut list, "2", "Fix it");
        moved(&mut list, "1", "completed");
        assert_eq!(
            statuses(moved(&mut list, "2", "in_progress")),
            [
                ("Read it".to_owned(), TodoStatus::Completed),
                ("Fix it".to_owned(), TodoStatus::InProgress)
            ]
        );
        assert_eq!(statuses(moved(&mut list, "2", "deleted")).len(), 1);
        assert_eq!(moved(&mut list, "9", "completed"), None);
    }

    #[test]
    fn a_new_task_after_everything_is_done_starts_a_new_list() {
        let mut list = TodoList::default();
        created(&mut list, "1", "Old");
        moved(&mut list, "1", "completed");
        assert_eq!(
            statuses(created(&mut list, "2", "New")),
            [("New".to_owned(), TodoStatus::Pending)]
        );
    }

    #[test]
    fn a_list_written_whole_replaces_the_one_before() {
        let mut list = TodoList::default();
        created(&mut list, "1", "Old");
        let todos = json!({ "todos": [
            { "content": "Test it", "activeForm": "Testing it", "status": "in_progress" },
        ] });
        assert_eq!(
            statuses(list.learn("TodoWrite", &todos, &json!({}))),
            [("Test it".to_owned(), TodoStatus::InProgress)]
        );
        assert_eq!(list.learn("Read", &json!({}), &json!({})), None);
    }
}
