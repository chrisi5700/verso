//! OpenRouter, which offers the models of many companies with one key.

use crate::{Account, Answer, Error, Key, Model, Pick, Questions, Task, Work};
use serde_json::{Map, Value, json};
use std::time::Duration;

const ADDRESS: &str = "https://openrouter.ai/api/v1";
const TIMEOUT: Duration = Duration::from_secs(20);
/// Models need longer.
const PATIENCE: Duration = Duration::from_secs(90);

/// Its functions wait for the network, so they belong on another thread.
pub struct OpenRouter {
    address: String,
    agent: ureq::Agent,
}

impl Default for OpenRouter {
    fn default() -> Self {
        Self::at(ADDRESS)
    }
}

impl OpenRouter {
    /// The models chosen until the user picks others.
    pub const WRITES: &str = "~anthropic/claude-haiku-latest";
    pub const DECIDES: &str = "~typesafe/jev-latest";

    fn at(address: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .build();
        Self {
            address: address.to_owned(),
            agent: config.into(),
        }
    }

    fn get(&self, path: &str, key: Option<&Key>) -> Result<Value, Error> {
        let failed = |error: ureq::Error| Error::Failed(error.to_string());
        let mut request = self.agent.get(format!("{}{path}", self.address));
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {}", key.reveal()));
        }
        read(request.call().map_err(failed)?)
    }

    fn post(&self, path: &str, key: &Key, body: &Value) -> Result<Value, Error> {
        let request = self
            .agent
            .post(format!("{}{path}", self.address))
            .header("Authorization", format!("Bearer {}", key.reveal()))
            .header("Content-Type", "application/json")
            .config()
            .timeout_global(Some(PATIENCE))
            .build();
        let response = request.send(body.to_string());
        read(response.map_err(|error| Error::Failed(error.to_string()))?)
    }

    /// Has a model write something, and returns it as JSON.
    pub fn write(&self, key: &Key, model: &str, task: &Task) -> Result<Answer<Value>, Error> {
        let body = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": task.instructions },
                { "role": "user", "content": task.text },
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": "answer", "strict": true, "schema": task.form },
            },
            "provider": { "require_parameters": true },
        });
        let answer = self.post("/chat/completions", key, &body)?;
        let text = answer["choices"][0]["message"]["content"].as_str();
        let value = text.and_then(|text| serde_json::from_str(text).ok());
        let unexpected = || Error::Failed("The model's answer could not be read".into());
        Ok(Answer {
            value: value.ok_or_else(unexpected)?,
            cost: cost(&answer),
        })
    }

    /// Has a model pick an option for every question. `None` stands for those
    /// it did not answer.
    pub fn decide(
        &self,
        key: &Key,
        model: &str,
        asked: &Questions,
    ) -> Result<Answer<Vec<Option<Pick>>>, Error> {
        let options: Map<_, _> = asked
            .options
            .iter()
            .map(|(name, about)| (name.clone(), json!(about)))
            .collect();
        let questions = asked.questions.iter().enumerate().map(|(index, text)| {
            let question = json!({ "type": "choice", "instructions": text, "criteria": options });
            (format!("q{index}"), question)
        });
        let questions: Map<_, _> = questions.collect();
        let body = json!({ "model": model, "state": asked.state, "questions": questions });
        let answer = self.post("/decisions", key, &body)?;
        let pick = |index: usize| {
            let answer = &answer["answers"][format!("q{index}")];
            let option = answer["choice"].as_str()?;
            // Nothing outside the options may come back.
            options.contains_key(option).then(|| Pick {
                option: option.to_owned(),
                likely: answer["probabilities"][option]
                    .as_f64()
                    .or(answer["confidence"].as_f64())
                    .unwrap_or_default(),
            })
        };
        Ok(Answer {
            value: (0..asked.questions.len()).map(pick).collect(),
            cost: cost(&answer),
        })
    }

    /// Asks whether a key works, which costs nothing.
    pub fn account(&self, key: &Key) -> Result<Account, Error> {
        account(&self.get("/key", Some(key))?["data"])
    }

    /// The models for one kind of work, by name. This needs no key.
    pub fn models(&self, work: Work) -> Result<Vec<Model>, Error> {
        let kind = match work {
            Work::Write => "text",
            Work::Decide => "decisions",
        };
        let body = self.get(&format!("/models?output_modalities={kind}"), None)?;
        let unexpected = || Error::Failed("The list of models could not be read".into());
        let mut models: Vec<_> = body["data"]
            .as_array()
            .ok_or_else(unexpected)?
            .iter()
            .filter_map(model)
            .collect();
        models.sort_by_key(|model| model.name.to_lowercase());
        Ok(models)
    }
}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Value, Error> {
    let status = response.status();
    if status.as_u16() == 401 {
        return Err(Error::Refused);
    }
    let text = response.body_mut().read_to_string();
    let text = text.map_err(|error| Error::Failed(error.to_string()))?;
    let body: Value = serde_json::from_str(&text).unwrap_or_default();
    // Some failures only show up in the answer.
    let message = body["error"]["message"].as_str();
    if !status.is_success() || message.is_some() {
        let message = message.map_or(format!("OpenRouter answered {status}"), String::from);
        return Err(Error::Failed(message));
    }
    Ok(body)
}

fn cost(answer: &Value) -> f64 {
    answer["usage"]["cost"].as_f64().unwrap_or_default()
}

fn account(data: &Value) -> Result<Account, Error> {
    if data["is_management_key"] == true {
        return Err(Error::ManagementKey);
    }
    let unexpected = || Error::Failed("OpenRouter's answer about the key could not be read".into());
    Ok(Account {
        label: data["label"].as_str().ok_or_else(unexpected)?.to_owned(),
        used_this_month: data["usage_monthly"].as_f64().unwrap_or_default(),
        left: data["limit_remaining"].as_f64(),
    })
}

fn model(data: &Value) -> Option<Model> {
    let id = data["id"].as_str()?;
    if id.ends_with(":batch") {
        // These answer hours later.
        return None;
    }
    let price = |kind: &str| {
        let price: f64 = data["pricing"][kind].as_str()?.parse().ok()?;
        // Below zero means that it depends on the request.
        (price >= 0.).then_some(price * 1e6)
    };
    Some(Model {
        id: id.to_owned(),
        name: data["name"].as_str().unwrap_or(id).to_owned(),
        price: price("prompt").zip(price("completion")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    /// Answers one request, and returns what was asked.
    fn answer(status: &str, body: &str) -> (OpenRouter, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let length = body.len();
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        let asked = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (mut request, mut part) = (Vec::new(), [0; 1024]);
            // What is sent along is JSON, so it ends with a brace.
            let is_whole = |request: &[u8]| match request.starts_with(b"POST") {
                true => request.ends_with(b"}"),
                false => request.ends_with(b"\r\n\r\n"),
            };
            while !is_whole(&request) {
                let read = stream.read(&mut part).unwrap();
                assert!(read > 0, "the request is not complete");
                request.extend(&part[..read]);
            }
            stream.write_all(reply.as_bytes()).unwrap();
            String::from_utf8(request).unwrap()
        });
        (OpenRouter::at(&address), asked)
    }

    #[test]
    fn a_key_is_checked() {
        let key = Key::new(" sk-secret\n").unwrap();
        assert!(Key::new("two words").is_none() && Key::new(" ").is_none());
        assert!(!format!("{key:?}").contains("secret"));

        let body = r#"{"data":{"label":"sk-...ret","usage_monthly":2.5,"limit_remaining":7}}"#;
        let (service, asked) = answer("200 OK", body);
        let account = service.account(&key).unwrap();
        assert_eq!(account.label, "sk-...ret");
        assert_eq!((account.used_this_month, account.left), (2.5, Some(7.)));
        let asked = asked.join().unwrap();
        assert!(asked.starts_with("GET /key "), "{asked}");
        assert!(asked.contains("Bearer sk-secret\r\n"), "{asked}");

        let (service, _) = answer("401 Unauthorized", r#"{"error":{"message":"No"}}"#);
        assert_eq!(service.account(&key), Err(Error::Refused));
        let (service, _) = answer("500 Broken", r#"{"error":{"message":"Try later"}}"#);
        let failed = Err(Error::Failed("Try later".into()));
        assert_eq!(service.account(&key), failed);
        let (service, _) = answer("200 OK", r#"{"data":{"is_management_key":true}}"#);
        assert_eq!(service.account(&key), Err(Error::ManagementKey));
    }

    #[test]
    fn models_are_listed_with_their_price() {
        let body = r#"{"data":[
            {"id":"z/z","name":"Z","pricing":{"prompt":"-1","completion":"-1"}},
            {"id":"a/b:batch","name":"B","pricing":{"prompt":"0.1","completion":"0"}},
            {"id":"a/b","name":"b","pricing":{"prompt":"0.0000001","completion":"0.0000005"}}
        ]}"#;
        let (service, asked) = answer("200 OK", body);
        let models = service.models(Work::Decide).unwrap();
        let names: Vec<_> = models.iter().map(|model| model.name.as_str()).collect();
        assert_eq!(names, ["b", "Z"]);
        let (read, written) = models[0].price.unwrap();
        assert!((read - 0.1).abs() < 1e-9 && (written - 0.5).abs() < 1e-9);
        assert_eq!(models[1].price, None);
        let asked = asked.join().unwrap();
        assert!(asked.contains("output_modalities=decisions") && !asked.contains("Bearer"));
    }

    fn sent(asked: JoinHandle<String>, path: &str) -> Value {
        let asked = asked.join().unwrap();
        assert!(asked.starts_with(&format!("POST {path} ")), "{asked}");
        assert!(asked.contains("Bearer sk\r\n"), "{asked}");
        serde_json::from_str(asked.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    #[test]
    fn a_text_is_written_in_the_form_asked_for() {
        let key = Key::new("sk").unwrap();
        let task = Task {
            instructions: "Do".into(),
            text: "this".into(),
            form: json!({ "type": "object" }),
        };
        let body = r#"{"choices":[{"message":{"content":"{\"a\":1}"}}],"usage":{"cost":0.25}}"#;
        let (service, asked) = answer("200 OK", body);
        let written = service.write(&key, "m", &task).unwrap();
        assert_eq!((&written.value["a"], written.cost), (&json!(1), 0.25));
        let asked = sent(asked, "/chat/completions");
        assert_eq!(asked["model"], "m");
        let form = &asked["response_format"]["json_schema"]["schema"];
        assert_eq!(*form, task.form);

        for body in [
            r#"{"choices":[{"message":{"content":"Sure!"}}]}"#,
            r#"{"error":{"message":"No provider"}}"#,
        ] {
            let (service, _) = answer("200 OK", body);
            assert!(service.write(&key, "m", &task).is_err());
        }
    }

    #[test]
    fn only_known_options_are_picked() {
        let asked = Questions {
            state: "s".into(),
            questions: ["one", "two", "three"].map(String::from).into(),
            options: vec![("A".into(), "about a".into()), ("B".into(), "b".into())],
        };
        let body = r#"{"answers":{
            "q0":{"type":"choice","choice":"B","probabilities":{"A":0.25,"B":0.75}},
            "q1":{"type":"refusal"},
            "q2":{"type":"choice","choice":"C","probabilities":{"C":1}}
        },"usage":{"cost":0.5}}"#;
        let (service, request) = answer("200 OK", body);
        let key = Key::new("sk").unwrap();
        let answer = service.decide(&key, "m", &asked).unwrap();
        let pick = Pick {
            option: "B".into(),
            likely: 0.75,
        };
        assert_eq!(
            (answer.value, answer.cost),
            (vec![Some(pick), None, None], 0.5)
        );
        let request = sent(request, "/decisions");
        assert_eq!(request["questions"]["q2"]["instructions"], "three");
        assert_eq!(request["questions"]["q0"]["criteria"]["A"], "about a");
    }
}
