use crate::framework::detect::{PhpFramework, detect_php_framework};
use crate::framework::symfony::{
    DoctrineEntityRepoPair, SymfonyConsoleCommand, SymfonyParameter, SymfonyRoute,
    SymfonyTranslationEntry, index_doctrine_entity_repositories, index_symfony_commands,
    index_symfony_parameters, index_symfony_routes, index_symfony_translations,
};
use crate::framework::yii_common::{
    ActiveRecordModelInfo, TranslationEntry, YiiAliasEntry, collect_yii_aliases,
    index_active_record_models, index_migration_tables, index_yii_translations,
};
use crate::framework::yii2::{
    Yii2ActionEntry, Yii2ComponentEntry, index_yii2_components, index_yii2_controller_actions,
};
use crate::framework::yii3::{
    Yii3DiBinding, Yii3Route, discover_yii3_route_files, index_yii3_di_bindings,
    parse_yii3_routes_from_str,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug)]
pub struct ProjectIndex {
    pub root: PathBuf,
    pub framework: Option<PhpFramework>,
    open_buffers: HashMap<PathBuf, String>,
    yii3_route_cache: HashMap<PathBuf, (Option<SystemTime>, Vec<Yii3Route>)>,
    aliases_cache: Option<BTreeMap<String, YiiAliasEntry>>,
    translations_cache: Option<Vec<TranslationEntry>>,
    yii2_actions_cache: Option<Vec<Yii2ActionEntry>>,
    yii2_components_cache: Option<BTreeMap<String, Yii2ComponentEntry>>,
    yii3_di_cache: Option<Vec<Yii3DiBinding>>,
    models_cache: Option<HashMap<String, ActiveRecordModelInfo>>,
    symfony_routes_cache: Option<Vec<SymfonyRoute>>,
    symfony_translations_cache: Option<Vec<SymfonyTranslationEntry>>,
    symfony_params_cache: Option<BTreeMap<String, SymfonyParameter>>,
    doctrine_pairs_cache: Option<Vec<DoctrineEntityRepoPair>>,
    symfony_commands_cache: Option<Vec<SymfonyConsoleCommand>>,
}

impl ProjectIndex {
    pub fn new(root: PathBuf) -> Self {
        let framework = detect_php_framework(&root);
        Self {
            root,
            framework,
            open_buffers: HashMap::new(),
            yii3_route_cache: HashMap::new(),
            aliases_cache: None,
            translations_cache: None,
            yii2_actions_cache: None,
            yii2_components_cache: None,
            yii3_di_cache: None,
            models_cache: None,
            symfony_routes_cache: None,
            symfony_translations_cache: None,
            symfony_params_cache: None,
            doctrine_pairs_cache: None,
            symfony_commands_cache: None,
        }
    }

    pub fn invalidate_project_caches(&mut self) {
        self.aliases_cache = None;
        self.translations_cache = None;
        self.yii2_actions_cache = None;
        self.yii2_components_cache = None;
        self.yii3_di_cache = None;
        self.models_cache = None;
        self.symfony_routes_cache = None;
        self.symfony_translations_cache = None;
        self.symfony_params_cache = None;
        self.doctrine_pairs_cache = None;
        self.symfony_commands_cache = None;
    }

    pub fn update_open_buffer(&mut self, path: PathBuf, content: String) {
        self.yii3_route_cache.remove(&path);
        self.invalidate_project_caches();
        self.open_buffers.insert(path, content);
    }

    pub fn close_open_buffer(&mut self, path: &Path) {
        self.open_buffers.remove(path);
        self.yii3_route_cache.remove(path);
        self.invalidate_project_caches();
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

    pub fn yii_aliases(&mut self) -> BTreeMap<String, YiiAliasEntry> {
        if let Some(cached) = &self.aliases_cache {
            return cached.clone();
        }
        let aliases = collect_yii_aliases(&self.root);
        self.aliases_cache = Some(aliases.clone());
        aliases
    }

    pub fn yii_translations(&mut self) -> Vec<TranslationEntry> {
        if let Some(cached) = &self.translations_cache {
            return cached.clone();
        }
        let entries = index_yii_translations(&self.root);
        self.translations_cache = Some(entries.clone());
        entries
    }

    pub fn yii2_controller_actions(&mut self) -> Vec<Yii2ActionEntry> {
        if let Some(cached) = &self.yii2_actions_cache {
            return cached.clone();
        }
        let actions = index_yii2_controller_actions(&self.root);
        self.yii2_actions_cache = Some(actions.clone());
        actions
    }

    pub fn yii2_components(&mut self) -> BTreeMap<String, Yii2ComponentEntry> {
        if let Some(cached) = &self.yii2_components_cache {
            return cached.clone();
        }
        let comps = index_yii2_components(&self.root);
        self.yii2_components_cache = Some(comps.clone());
        comps
    }

    pub fn yii3_di_bindings(&mut self) -> Vec<Yii3DiBinding> {
        if let Some(cached) = &self.yii3_di_cache {
            return cached.clone();
        }
        let bindings = index_yii3_di_bindings(&self.root);
        self.yii3_di_cache = Some(bindings.clone());
        bindings
    }

    pub fn active_record_models(&mut self) -> HashMap<String, ActiveRecordModelInfo> {
        if let Some(cached) = &self.models_cache {
            return cached.clone();
        }
        let tables = index_migration_tables(&self.root);
        let models = index_active_record_models(&self.root, &tables);
        self.models_cache = Some(models.clone());
        models
    }

    pub fn symfony_routes(&mut self) -> Vec<SymfonyRoute> {
        if let Some(cached) = &self.symfony_routes_cache {
            return cached.clone();
        }
        let routes = index_symfony_routes(&self.root);
        self.symfony_routes_cache = Some(routes.clone());
        routes
    }

    pub fn symfony_translations(&mut self) -> Vec<SymfonyTranslationEntry> {
        if let Some(cached) = &self.symfony_translations_cache {
            return cached.clone();
        }
        let entries = index_symfony_translations(&self.root);
        self.symfony_translations_cache = Some(entries.clone());
        entries
    }

    pub fn symfony_parameters(&mut self) -> BTreeMap<String, SymfonyParameter> {
        if let Some(cached) = &self.symfony_params_cache {
            return cached.clone();
        }
        let params = index_symfony_parameters(&self.root);
        self.symfony_params_cache = Some(params.clone());
        params
    }

    pub fn doctrine_entity_repositories(&mut self) -> Vec<DoctrineEntityRepoPair> {
        if let Some(cached) = &self.doctrine_pairs_cache {
            return cached.clone();
        }
        let pairs = index_doctrine_entity_repositories(&self.root);
        self.doctrine_pairs_cache = Some(pairs.clone());
        pairs
    }

    pub fn symfony_commands(&mut self) -> Vec<SymfonyConsoleCommand> {
        if let Some(cached) = &self.symfony_commands_cache {
            return cached.clone();
        }
        let commands = index_symfony_commands(&self.root);
        self.symfony_commands_cache = Some(commands.clone());
        commands
    }
}
