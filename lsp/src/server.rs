//! LSP loop: documents, requests and the diagnostics worker.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::notification::{self as note, Notification as _};
use lsp_types::request::{self as req, Request as _};
use lsp_types::*;
use serde_json::Value;

use crate::model::{Access, Index, Span};
use crate::text::{self, Encoding, Lines};
use crate::{actions, complete, diagnostics, hints, hover, index, nav, tokens};

struct Document {
    text: String,
    version: i32,
    lines: Lines,
    index: Option<Rc<Index>>,
}

impl Document {
    fn index(&mut self) -> Rc<Index> {
        self.index
            .get_or_insert_with(|| Rc::new(index::build(&self.text, None)))
            .clone()
    }
}

struct Job {
    uri: Uri,
    version: i32,
    text: String,
}

pub struct Server {
    connection: Connection,
    documents: HashMap<Uri, Document>,
    encoding: Encoding,
    snippets: bool,
    jobs: mpsc::Sender<Option<Job>>,
}

pub fn capabilities(encoding: Encoding) -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(match encoding {
            Encoding::Utf8 => PositionEncodingKind::UTF8,
            Encoding::Utf16 => PositionEncodingKind::UTF16,
        }),
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::INCREMENTAL)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some([".", ":", "(", "[", "&", "!", "?"].map(String::from).to_vec()),
            ..CompletionOptions::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(["(", ",", "{"].map(String::from).to_vec()),
            retrigger_characters: Some([":", " "].map(String::from).to_vec()),
            ..SignatureHelpOptions::default()
        }),
        definition_provider: Some(OneOf::Left(true)),
        type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
            ..CodeActionOptions::default()
        })),
        document_formatting_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: WorkDoneProgressOptions::default(),
        })),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
            legend: tokens::legend(),
            range: Some(true),
            full: Some(SemanticTokensFullOptions::Bool(true)),
            ..SemanticTokensOptions::default()
        })),
        inlay_hint_provider: Some(OneOf::Left(true)),
        ..ServerCapabilities::default()
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error + Sync + Send>> {
    let (connection, io) = Connection::stdio();
    let (id, params) = connection.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(params)?;
    let encoding = params
        .capabilities
        .general
        .as_ref()
        .and_then(|g| g.position_encodings.as_ref())
        .filter(|encodings| encodings.contains(&PositionEncodingKind::UTF8))
        .map_or(Encoding::Utf16, |_| Encoding::Utf8);
    let snippets = params
        .capabilities
        .text_document
        .as_ref()
        .and_then(|t| t.completion.as_ref())
        .and_then(|c| c.completion_item.as_ref())
        .and_then(|i| i.snippet_support)
        .unwrap_or(false);
    let result = InitializeResult {
        capabilities: capabilities(encoding),
        server_info: Some(ServerInfo {
            name: "recs-lsp".into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
        }),
    };
    connection.initialize_finish(id, serde_json::to_value(result)?)?;

    let (jobs, receiver) = mpsc::channel::<Option<Job>>();
    let sender = connection.sender.clone();
    let worker = thread::Builder::new()
        .name("recs-diagnostics".into())
        .spawn(move || diagnostics_worker(receiver, sender, encoding))?;

    let mut server = Server {
        connection,
        documents: HashMap::new(),
        encoding,
        snippets,
        jobs,
    };
    server.main_loop()?;
    let _ = server.jobs.send(None);
    drop(server);
    let _ = worker.join();
    io.join()?;
    Ok(())
}

/// Check the newest text of each document; older queued versions are skipped.
fn diagnostics_worker(receiver: mpsc::Receiver<Option<Job>>, sender: crossbeam_channel::Sender<Message>, encoding: Encoding) {
    while let Ok(Some(first)) = receiver.recv() {
        let mut pending: Vec<Job> = vec![first];
        let mut stop = false;
        while let Ok(next) = receiver.try_recv() {
            match next {
                Some(job) => {
                    pending.retain(|j| j.uri != job.uri);
                    pending.push(job);
                }
                None => stop = true,
            }
        }
        for job in pending {
            let lines = Lines::new(&job.text, encoding);
            let compiled = diagnostics::compile(&job.text);
            let ix = index::build(&job.text, None);
            let diagnostics = diagnostics::convert(&job.uri, &job.text, &lines, &ix, &compiled);
            let params = PublishDiagnosticsParams {
                uri: job.uri,
                diagnostics,
                version: Some(job.version),
            };
            let notification = Notification::new(note::PublishDiagnostics::METHOD.into(), params);
            if sender.send(Message::Notification(notification)).is_err() {
                return;
            }
        }
        if stop {
            return;
        }
    }
}

impl Server {
    fn main_loop(&mut self) -> Result<(), Box<dyn std::error::Error + Sync + Send>> {
        while let Ok(message) = self.connection.receiver.recv() {
            match message {
                Message::Request(request) => {
                    if self.connection.handle_shutdown(&request)? {
                        return Ok(());
                    }
                    let id = request.id.clone();
                    let response = match self.request(request) {
                        Ok(value) => Response::new_ok(id, value),
                        Err((code, message)) => Response::new_err(id, code as i32, message),
                    };
                    self.connection.sender.send(Message::Response(response))?;
                }
                Message::Notification(notification) => self.notification(notification),
                Message::Response(_) => {}
            }
        }
        Ok(())
    }

    fn schedule(&self, uri: &Uri) {
        if let Some(document) = self.documents.get(uri) {
            let _ = self.jobs.send(Some(Job {
                uri: uri.clone(),
                version: document.version,
                text: document.text.clone(),
            }));
        }
    }

    fn notification(&mut self, notification: Notification) {
        match notification.method.as_str() {
            note::DidOpenTextDocument::METHOD => {
                let Ok(params) = serde_json::from_value::<DidOpenTextDocumentParams>(notification.params) else {
                    return;
                };
                let document = params.text_document;
                let lines = Lines::new(&document.text, self.encoding);
                self.documents.insert(
                    document.uri.clone(),
                    Document {
                        text: document.text,
                        version: document.version,
                        lines,
                        index: None,
                    },
                );
                self.schedule(&document.uri);
            }
            note::DidChangeTextDocument::METHOD => {
                let Ok(params) = serde_json::from_value::<DidChangeTextDocumentParams>(notification.params) else {
                    return;
                };
                let uri = params.text_document.uri;
                let Some(document) = self.documents.get_mut(&uri) else {
                    return;
                };
                for change in params.content_changes {
                    match change.range {
                        Some(range) => text::apply(&mut document.text, &document.lines, range, &change.text),
                        None => document.text = change.text,
                    }
                    document.lines = Lines::new(&document.text, self.encoding);
                }
                document.version = params.text_document.version;
                document.index = None;
                self.schedule(&uri);
            }
            note::DidCloseTextDocument::METHOD => {
                if let Ok(params) = serde_json::from_value::<DidCloseTextDocumentParams>(notification.params) {
                    self.documents.remove(&params.text_document.uri);
                    let clear = PublishDiagnosticsParams {
                        uri: params.text_document.uri,
                        diagnostics: Vec::new(),
                        version: None,
                    };
                    let _ = self.connection.sender.send(Message::Notification(Notification::new(
                        note::PublishDiagnostics::METHOD.into(),
                        clear,
                    )));
                }
            }
            _ => {}
        }
    }

    fn request(&mut self, request: Request) -> Result<Value, (ErrorCode, String)> {
        fn parse<P: serde::de::DeserializeOwned>(value: Value) -> Result<P, (ErrorCode, String)> {
            serde_json::from_value(value).map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
        }
        fn ok<T: serde::Serialize>(value: T) -> Result<Value, (ErrorCode, String)> {
            serde_json::to_value(value).map_err(|e| (ErrorCode::InternalError, e.to_string()))
        }
        let snippets = self.snippets;
        match request.method.as_str() {
            req::Completion::METHOD => {
                let params: CompletionParams = parse(request.params)?;
                let position = params.text_document_position;
                let Some(document) = self.documents.get(&position.text_document.uri) else {
                    return ok(Value::Null);
                };
                let offset = document.lines.offset(&document.text, position.position);
                let items = complete::complete(&complete::Request {
                    text: &document.text,
                    offset,
                    lines: &document.lines,
                    snippets,
                });
                ok(CompletionResponse::List(CompletionList {
                    is_incomplete: false,
                    items,
                }))
            }
            req::HoverRequest::METHOD => {
                let params: HoverParams = parse(request.params)?;
                let (document, offset) = self.at(&params.text_document_position_params)?;
                let ix = document.index();
                let result = hover::hover(&ix, &document.text, offset).map(|h| lsp_types::Hover {
                    contents: HoverContents::Markup(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: h.markdown,
                    }),
                    range: Some(document.lines.range(&document.text, h.span)),
                });
                ok(result)
            }
            req::SignatureHelpRequest::METHOD => {
                let params: SignatureHelpParams = parse(request.params)?;
                let (document, offset) = self.at(&params.text_document_position_params)?;
                let ix = document.index();
                let mut help = hints::signature_help(&ix, &document.text, offset);
                if help.is_none() {
                    // The statement may lack its `;` while it is being typed.
                    let terminated = terminate_line(&document.text, offset);
                    let ix = index::build(&terminated, None);
                    help = hints::signature_help(&ix, &terminated, offset);
                }
                ok(help.map(|s| SignatureHelp {
                    signatures: vec![SignatureInformation {
                        label: s.label,
                        documentation: s.doc.map(|value| {
                            Documentation::MarkupContent(MarkupContent {
                                kind: MarkupKind::Markdown,
                                value,
                            })
                        }),
                        parameters: Some(
                            s.params
                                .iter()
                                .map(|&(a, b)| ParameterInformation {
                                    label: ParameterLabel::LabelOffsets([a, b]),
                                    documentation: None,
                                })
                                .collect(),
                        ),
                        active_parameter: Some(s.active),
                    }],
                    active_signature: Some(0),
                    active_parameter: Some(s.active),
                }))
            }
            req::GotoDefinition::METHOD => {
                let params: GotoDefinitionParams = parse(request.params)?;
                let uri = params.text_document_position_params.text_document.uri.clone();
                let (document, offset) = self.at(&params.text_document_position_params)?;
                let ix = document.index();
                ok(nav::definition(&ix, offset).map(|span| {
                    GotoDefinitionResponse::Scalar(Location::new(uri, document.lines.range(&document.text, span)))
                }))
            }
            req::GotoTypeDefinition::METHOD => {
                let params: GotoDefinitionParams = parse(request.params)?;
                let uri = params.text_document_position_params.text_document.uri.clone();
                let (document, offset) = self.at(&params.text_document_position_params)?;
                let ix = document.index();
                ok(nav::type_definition(&ix, offset).map(|span| {
                    GotoDefinitionResponse::Scalar(Location::new(uri, document.lines.range(&document.text, span)))
                }))
            }
            req::References::METHOD => {
                let params: ReferenceParams = parse(request.params)?;
                let uri = params.text_document_position.text_document.uri.clone();
                let include = params.context.include_declaration;
                let (document, offset) = self.at(&params.text_document_position)?;
                let ix = document.index();
                let locations: Vec<Location> = nav::occurrences(&ix, offset)
                    .into_iter()
                    .filter(|(_, access)| include || *access != Access::Decl)
                    .map(|(span, _)| Location::new(uri.clone(), document.lines.range(&document.text, span)))
                    .collect();
                ok(locations)
            }
            req::DocumentHighlightRequest::METHOD => {
                let params: DocumentHighlightParams = parse(request.params)?;
                let (document, offset) = self.at(&params.text_document_position_params)?;
                let ix = document.index();
                let highlights: Vec<DocumentHighlight> = nav::occurrences(&ix, offset)
                    .into_iter()
                    .map(|(span, access)| DocumentHighlight {
                        range: document.lines.range(&document.text, span),
                        kind: Some(match access {
                            Access::Write => DocumentHighlightKind::WRITE,
                            Access::Decl => DocumentHighlightKind::TEXT,
                            Access::Read => DocumentHighlightKind::READ,
                        }),
                    })
                    .collect();
                ok(highlights)
            }
            req::PrepareRenameRequest::METHOD => {
                let params: TextDocumentPositionParams = parse(request.params)?;
                let (document, offset) = self.at(&params)?;
                let ix = document.index();
                ok(nav::prepare_rename(&ix, offset).map(|span| PrepareRenameResponse::Range(document.lines.range(&document.text, span))))
            }
            req::Rename::METHOD => {
                let params: RenameParams = parse(request.params)?;
                let uri = params.text_document_position.text_document.uri.clone();
                let (document, offset) = self.at(&params.text_document_position)?;
                let ix = document.index();
                match nav::rename(&ix, offset, &params.new_name) {
                    Ok(spans) => {
                        let edits = spans
                            .into_iter()
                            .map(|span| TextEdit::new(document.lines.range(&document.text, span), params.new_name.clone()))
                            .collect();
                        ok(WorkspaceEdit {
                            changes: Some(HashMap::from([(uri, edits)])),
                            ..WorkspaceEdit::default()
                        })
                    }
                    Err(nav::RenameError::NotRenamable) => Err((ErrorCode::InvalidRequest, "only declarations and locals can be renamed".into())),
                    Err(nav::RenameError::Invalid(why)) => Err((ErrorCode::InvalidParams, format!("cannot rename: {why}"))),
                    Err(nav::RenameError::Conflict(why)) => Err((ErrorCode::InvalidParams, format!("cannot rename: {why}"))),
                }
            }
            req::DocumentSymbolRequest::METHOD => {
                let params: DocumentSymbolParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                let ix = document.index();
                let symbols = nav::symbols(&ix, &document.text);
                let convert = |s: &nav::Symbol| document_symbol(s, &document.text, &document.lines);
                ok(DocumentSymbolResponse::Nested(symbols.iter().map(convert).collect()))
            }
            req::WorkspaceSymbolRequest::METHOD => {
                let params: WorkspaceSymbolParams = parse(request.params)?;
                let query = params.query.to_lowercase();
                let mut out = Vec::new();
                for (uri, document) in self.documents.iter_mut() {
                    let ix = document.index();
                    for symbol in nav::symbols(&ix, &document.text) {
                        if !symbol.name.to_lowercase().contains(&query) {
                            continue;
                        }
                        #[allow(deprecated)]
                        out.push(SymbolInformation {
                            name: symbol.name.clone(),
                            kind: symbol_kind(symbol.kind),
                            tags: None,
                            deprecated: None,
                            location: Location::new(uri.clone(), document.lines.range(&document.text, symbol.selection)),
                            container_name: None,
                        });
                    }
                }
                ok(WorkspaceSymbolResponse::Flat(out))
            }
            req::CodeActionRequest::METHOD => {
                let params: CodeActionParams = parse(request.params)?;
                let uri = params.text_document.uri.clone();
                let document = self.document(&uri)?;
                let start = document.lines.offset(&document.text, params.range.start);
                let end = document.lines.offset(&document.text, params.range.end);
                let ix = document.index();
                let actions: Vec<CodeActionOrCommand> = actions::fixes(&ix, &document.text, Span::new(start, end))
                    .into_iter()
                    .map(|fix| {
                        let edits = fix
                            .edits
                            .into_iter()
                            .map(|(span, text)| TextEdit::new(document.lines.range(&document.text, span), text))
                            .collect();
                        CodeActionOrCommand::CodeAction(CodeAction {
                            title: fix.title,
                            kind: Some(CodeActionKind::QUICKFIX),
                            is_preferred: Some(fix.preferred),
                            edit: Some(WorkspaceEdit {
                                changes: Some(HashMap::from([(uri.clone(), edits)])),
                                ..WorkspaceEdit::default()
                            }),
                            ..CodeAction::default()
                        })
                    })
                    .collect();
                ok(actions)
            }
            req::Formatting::METHOD => {
                let params: DocumentFormattingParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                let indent = if params.options.insert_spaces {
                    " ".repeat(params.options.tab_size.clamp(1, 16) as usize)
                } else {
                    "\t".into()
                };
                let edits: Vec<TextEdit> = actions::format(&document.text, &indent)
                    .into_iter()
                    .map(|(span, text)| TextEdit::new(document.lines.range(&document.text, span), text))
                    .collect();
                ok(edits)
            }
            req::FoldingRangeRequest::METHOD => {
                let params: FoldingRangeParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                let ix = document.index();
                let mut ranges: Vec<FoldingRange> = ix
                    .folds
                    .iter()
                    .filter_map(|&span| {
                        let start = document.lines.position(&document.text, span.start);
                        let end = document.lines.position(&document.text, span.end);
                        let comment = document.text[span.start as usize..].starts_with("//") || document.text[span.start as usize..].starts_with("/*");
                        (end.line > start.line).then(|| FoldingRange {
                            start_line: start.line,
                            start_character: Some(start.character),
                            end_line: end.line.saturating_sub(u32::from(!comment)),
                            end_character: None,
                            kind: comment.then_some(FoldingRangeKind::Comment),
                            collapsed_text: None,
                        })
                    })
                    .filter(|r| r.end_line > r.start_line)
                    .collect();
                // A declaration and its body fold the same lines: keep one.
                ranges.sort_by_key(|r| (r.start_line, std::cmp::Reverse(r.end_line)));
                ranges.dedup_by_key(|r| r.start_line);
                ok(ranges)
            }
            req::SemanticTokensFullRequest::METHOD => {
                let params: SemanticTokensParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                let ix = document.index();
                let data = tokens::encode(&ix, &document.text, &document.lines, None);
                ok(SemanticTokensResult::Tokens(SemanticTokens { result_id: None, data }))
            }
            req::SemanticTokensRangeRequest::METHOD => {
                let params: SemanticTokensRangeParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                let range = Span::new(
                    document.lines.offset(&document.text, params.range.start),
                    document.lines.offset(&document.text, params.range.end),
                );
                let ix = document.index();
                let data = tokens::encode(&ix, &document.text, &document.lines, Some(range));
                ok(SemanticTokensRangeResult::Tokens(SemanticTokens { result_id: None, data }))
            }
            req::InlayHintRequest::METHOD => {
                let params: InlayHintParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                let range = Span::new(
                    document.lines.offset(&document.text, params.range.start),
                    document.lines.offset(&document.text, params.range.end),
                );
                let ix = document.index();
                let hints: Vec<InlayHint> = hints::inlay_hints(&ix, &document.text, range)
                    .into_iter()
                    .map(|hint| InlayHint {
                        position: document.lines.position(&document.text, hint.offset),
                        label: InlayHintLabel::String(hint.label),
                        kind: Some(if hint.parameter { InlayHintKind::PARAMETER } else { InlayHintKind::TYPE }),
                        text_edits: None,
                        tooltip: None,
                        padding_left: None,
                        padding_right: Some(hint.parameter),
                        data: None,
                    })
                    .collect();
                ok(hints)
            }
            _ => Err((ErrorCode::MethodNotFound, format!("unsupported request {}", request.method))),
        }
    }

    fn document(&mut self, uri: &Uri) -> Result<&mut Document, (ErrorCode, String)> {
        self.documents
            .get_mut(uri)
            .ok_or((ErrorCode::InvalidParams, "document is not open".into()))
    }

    fn at(&mut self, position: &TextDocumentPositionParams) -> Result<(&mut Document, u32), (ErrorCode, String)> {
        let document = self.document(&position.text_document.uri)?;
        let offset = document.lines.offset(&document.text, position.position);
        Ok((document, offset))
    }
}

/// The text with `;` at the end of the cursor line, unless it already ends a
/// statement or opens a block.
pub fn terminate_line(text: &str, offset: u32) -> String {
    let at = (offset as usize).min(text.len());
    let eol = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let line = text[..eol].trim_end();
    if line.ends_with([';', '{', '}']) {
        return text.to_owned();
    }
    let end = line.len();
    format!("{};{}", &text[..end], &text[end..])
}

fn document_symbol(symbol: &nav::Symbol, text: &str, lines: &Lines) -> DocumentSymbol {
    #[allow(deprecated)]
    DocumentSymbol {
        name: symbol.name.clone(),
        detail: symbol.detail.clone(),
        kind: symbol_kind(symbol.kind),
        tags: None,
        deprecated: None,
        range: lines.range(text, symbol.full),
        selection_range: lines.range(text, symbol.selection),
        children: (!symbol.children.is_empty()).then(|| symbol.children.iter().map(|c| document_symbol(c, text, lines)).collect()),
    }
}

fn symbol_kind(kind: crate::model::DefKind) -> SymbolKind {
    use crate::model::DefKind as D;
    match kind {
        D::Struct | D::Projection => SymbolKind::STRUCT,
        D::Tag => SymbolKind::INTERFACE,
        D::Relation | D::Prefab => SymbolKind::CLASS,
        D::Event => SymbolKind::EVENT,
        D::Const => SymbolKind::CONSTANT,
        D::Mut | D::Derive => SymbolKind::VARIABLE,
        D::Entity => SymbolKind::OBJECT,
        D::Function => SymbolKind::FUNCTION,
        D::Query => SymbolKind::KEY,
        D::State => SymbolKind::ENUM,
        D::Variant => SymbolKind::ENUM_MEMBER,
        D::Phase => SymbolKind::NAMESPACE,
        D::System | D::Handler => SymbolKind::METHOD,
        D::Field => SymbolKind::FIELD,
    }
}
