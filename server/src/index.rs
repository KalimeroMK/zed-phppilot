use crate::framework::detect::{PhpFramework, detect_php_framework};
use crate::framework::yii3::{Yii3Route, discover_yii3_route_files, parse_yii3_routes_from_str};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug)]
pub struct ProjectIndex {
    pub root: PathBuf,
    pub framework: Option<PhpFramework>,
    open_buffers: HashMap<PathBuf, String>,
    yii3_route_cache: HashMap<PathBuf, (Option<SystemTime>, Vec<Yii3Route>)>,
}

impl ProjectIndex {
    pub fn new(root: PathBuf) -> Self {
        let framework = detect_php_framework(&root);
        Self {
            root,
            framework,
            open_buffers: HashMap::new(),
            yii3_route_cache: HashMap::new(),
        }
    }

    pub fn update_open_buffer(&mut self, path: PathBuf, content: String) {
        self.yii3_route_cache.remove(&path);
        self.open_buffers.insert(path, content);
    }

    pub fn close_open_buffer(&mut self, path: &Path) {
        self.open_buffers.remove(path);
        self.yii3_route_cache.remove(path);
    }

    pub fn get_document_text(&self, path: &Path) -> Option<String> {
        if let Some(buf) = self.open_buffers.get(path) {
            return Some(buf.clone());
        }
        fs::read_to_string(path).ok()
    }

    pub fn yii3_routes(&mut self) -> Vec<Yii3Route> {
        let files = discover_yii3_route_files(&self.root);
        let mut all_routes = Vec::new();

        for file_path in files {
            if let Some(live_content) = self.open_buffers.get(&file_path) {
                if let Ok(parsed) = parse_yii3_routes_from_str(live_content, &file_path) {
                    all_routes.extend(parsed);
                }
                continue;
            }

            let mtime = fs::metadata(&file_path)
                .ok()
                .and_then(|m| m.modified().ok());

            if let Some((cached_mtime, cached_routes)) = self.yii3_route_cache.get(&file_path)
                && *cached_mtime == mtime
            {
                all_routes.extend(cached_routes.clone());
                continue;
            }

            if let Ok(content) = fs::read_to_string(&file_path)
                && let Ok(parsed) = parse_yii3_routes_from_str(&content, &file_path)
            {
                all_routes.extend(parsed.clone());
                self.yii3_route_cache.insert(file_path, (mtime, parsed));
            }
        }

        all_routes
    }
}
