/// Where the qualification reports as it goes.
pub trait Progress: Send + Sync {
    /// One line of the requirement list (architecture section 14), including the closing
    /// refusal or success sentence.
    fn line(&self, text: &str);

    /// What is being worked on, for a status display; not part of the requirement list.
    fn working(&self, _text: &str) {}
}

impl<F: Fn(&str) + Send + Sync> Progress for F {
    fn line(&self, text: &str) {
        self(text);
    }
}
