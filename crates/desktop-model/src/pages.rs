

use zenpie_decl::DeclNode;


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    
    Ok,
    
    Warn,
    
    Error,
    
    Idle,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclRender {
    
    KeyValue(String, String),
    
    Table(Vec<String>, Vec<Vec<String>>),
    
    Other(String),
    
    Unsupported,
}


pub fn decl_render(node: &DeclNode) -> DeclRender {
    match node {
        DeclNode::KeyValue { label, value } => DeclRender::KeyValue(label.clone(), value.clone()),
        DeclNode::Table { columns, rows } => DeclRender::Table(columns.clone(), rows.clone()),
        DeclNode::Section { title, .. } => DeclRender::Other(title.clone()),
        DeclNode::Chart { title, .. } => DeclRender::Other(title.clone()),
        DeclNode::Link { label, .. } => DeclRender::Other(label.clone()),
        DeclNode::Form { .. } => DeclRender::Other("表单".to_string()),
        _ => DeclRender::Unsupported,
    }
}
