use serde::Serialize;

#[derive(Serialize)]
pub struct LarkMessage {
    pub msg_type: &'static str,
    pub card: LarkCard,
}

#[derive(Serialize, Clone)]
pub struct LarkCard {
    pub header: LarkHeader,
    pub elements: Vec<serde_json::Value>,
}

#[derive(Serialize, Clone)]
pub struct LarkHeader {
    pub template: String,
    pub title: LarkTitle,
}

#[derive(Serialize, Clone)]
pub struct LarkTitle {
    pub content: String,
    pub tag: &'static str,
}
