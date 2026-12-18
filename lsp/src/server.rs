//! LSP loop: documents, requests and the diagnostics worker.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, after, bounded, never, select};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::notification::{self as note, Notification as _};
use lsp_types::request::{self as req, Request as _};
use lsp_types::*;
use serde_json::Value;

use crate::model::{Access, Index, Span};
use crate::text::{Encoding, Lines};
use crate::{actions, colors, complete, diagnostics, hints, hover, index, nav, tokens};

struct Document {
    text: String,
    version: i32,
    revision: u64,
    check_at: Option<Instant>,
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

const CHECK_DELAY: Duration = Duration::from_millis(35);

struct Job {
    uri: Uri,
    revision: u64,
    text: String,
    lines: Lines,
}

struct Checked {
    uri: Uri,
    revision: u64,
    index: Option<Index>,
    diagnostics: Vec<Diagnostic>,
}

pub struct Server {
    connection: Connection,
    documents: HashMap<Uri, Document>,
    encoding: Encoding,
    snippets: bool,
    revision: u64,
    jobs: Sender<Job>,
    checked: Receiver<Checked>,
    checking: bool,
    wakeup: Receiver<Instant>,
}

pub fn capabilities(encoding: Encoding) -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(match encoding {
            Encoding::Utf8 => PositionEncodingKind::UTF8,
            Encoding::Utf16 => PositionEncodingKind::UTF16,
        }),
        text_document_sync: Some(TextDocumentSyncCapability::Kind(
            TextDocumentSyncKind::INCREMENTAL,
        )),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(
                (b'a'..=b'z')
                    .chain(b'A'..=b'Z')
                    .chain(b"_.:([&!? ".iter().copied())
                    .map(|byte| char::from(byte).to_string())
                    .collect(),
            ),
            ..CompletionOptions::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(["(", ",", "{"].map(String::from).to_vec()),
            retrigger_characters: Some([":", " "].map(String::from).to_vec()),
            ..SignatureHelpOptions::default()
        }),
        color_provider: Some(true.into()),
        declaration_provider: Some(DeclarationCapability::Simple(true)),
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
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: tokens::legend(),
                range: Some(true),
                full: Some(SemanticTokensFullOptions::Bool(true)),
                ..SemanticTokensOptions::default()
            },
        )),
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

    let (jobs, receiver) = bounded(1);
    let (results, checked) = bounded(1);
    let worker = thread::Builder::new()
        .name("recs-diagnostics".into())
        .spawn(move || diagnostics_worker(receiver, results))?;

    let mut server = Server {
        connection,
        documents: HashMap::new(),
        encoding,
        snippets,
        revision: 0,
        jobs,
        checked,
        checking: false,
        wakeup: never(),
    };
    let result = server.main_loop();
    drop(server);
    let _ = worker.join();
    result?;
    io.join()?;
    Ok(())
}

fn diagnostics_worker(receiver: Receiver<Job>, sender: Sender<Checked>) {
    while let Ok(job) = receiver.recv() {
        let (index, diagnostics) = catch_unwind(AssertUnwindSafe(|| {
            let (index, compiled) = index::analyze(&job.text);
            let diagnostics =
                diagnostics::convert(&job.uri, &job.text, &job.lines, &index, &compiled);
            (Some(index), diagnostics)
        }))
        .unwrap_or_else(|_| {
            (
                None,
                vec![Diagnostic {
                    severity: Some(DiagnosticSeverity::ERROR),
                    code: Some(NumberOrString::String("I000".into())),
                    source: Some("recs".into()),
                    message: "internal compiler error while checking this file".into(),
                    ..Diagnostic::default()
                }],
            )
        });
        if sender
            .send(Checked {
                uri: job.uri,
                revision: job.revision,
                index,
                diagnostics,
            })
            .is_err()
        {
            return;
        }
    }
}

impl Server {
    fn main_loop(&mut self) -> Result<(), Box<dyn std::error::Error + Sync + Send>> {
        loop {
            select! {
                recv(self.connection.receiver) -> message => match message {
                    Ok(Message::Request(request)) => {
                        if self.connection.handle_shutdown(&request)? {
                            return Ok(());
                        }
                        let id = request.id.clone();
                        let result = catch_unwind(AssertUnwindSafe(|| self.request(request)))
                            .unwrap_or_else(|_| Err((ErrorCode::InternalError, "internal error while handling the request".into())));
                        let response = match result {
                            Ok(value) => Response::new_ok(id, value),
                            Err((code, message)) => Response::new_err(id, code as i32, message),
                        };
                        self.connection.sender.send(Message::Response(response))?;
                    }
                    Ok(Message::Notification(notification)) => self.notification(notification),
                    Ok(Message::Response(_)) => {}
                    Err(_) => return Ok(()),
                },
                recv(self.checked) -> result => {
                    self.checking = false;
                    self.publish(result?)?;
                    self.check_ready();
                }
                recv(self.wakeup) -> _ => self.check_ready(),
            }
        }
    }

    fn check_ready(&mut self) {
        if self.checking {
            return;
        }
        let Some((at, (uri, document))) = self
            .documents
            .iter_mut()
            .filter_map(|(uri, document)| Some((document.check_at?, (uri, document))))
            .min_by_key(|(at, _)| *at)
        else {
            self.wakeup = never();
            return;
        };
        let delay = at.saturating_duration_since(Instant::now());
        if !delay.is_zero() {
            self.wakeup = after(delay);
            return;
        }
        self.wakeup = never();
        document.check_at = None;
        self.checking = self
            .jobs
            .send(Job {
                uri: uri.clone(),
                revision: document.revision,
                text: document.text.clone(),
                lines: document.lines.clone(),
            })
            .is_ok();
    }

    fn publish(&mut self, checked: Checked) -> Result<(), crossbeam_channel::SendError<Message>> {
        let Some(document) = self.documents.get_mut(&checked.uri) else {
            return Ok(());
        };
        if document.revision != checked.revision {
            return Ok(());
        }
        if document.index.is_none() {
            document.index = checked.index.map(Rc::new);
        }
        let params = PublishDiagnosticsParams {
            uri: checked.uri,
            diagnostics: checked.diagnostics,
            version: Some(document.version),
        };
        self.connection
            .sender
            .send(Message::Notification(Notification::new(
                note::PublishDiagnostics::METHOD.into(),
                params,
            )))
    }

    fn notification(&mut self, notification: Notification) {
        match notification.method.as_str() {
            note::DidOpenTextDocument::METHOD => {
                let Ok(params) =
                    serde_json::from_value::<DidOpenTextDocumentParams>(notification.params)
                else {
                    return;
                };
                let document = params.text_document;
                let lines = Lines::new(&document.text, self.encoding);
                self.revision += 1;
                self.documents.insert(
                    document.uri.clone(),
                    Document {
                        text: document.text,
                        version: document.version,
                        revision: self.revision,
                        check_at: Some(Instant::now()),
                        lines,
                        index: None,
                    },
                );
                self.check_ready();
            }
            note::DidChangeTextDocument::METHOD => {
                let Ok(params) =
                    serde_json::from_value::<DidChangeTextDocumentParams>(notification.params)
                else {
                    return;
                };
                let uri = params.text_document.uri;
                let Some(document) = self.documents.get_mut(&uri) else {
                    return;
                };
                if params.text_document.version <= document.version {
                    return;
                }
                for change in params.content_changes {
                    match change.range {
                        Some(range) => {
                            document
                                .lines
                                .apply(&mut document.text, range, &change.text)
                        }
                        None => {
                            document.text = change.text;
                            document.lines = Lines::new(&document.text, self.encoding);
                        }
                    }
                }
                document.version = params.text_document.version;
                document.index = None;
                self.revision += 1;
                document.revision = self.revision;
                document.check_at = Some(Instant::now() + CHECK_DELAY);
                self.check_ready();
            }
            note::DidCloseTextDocument::METHOD => {
                if let Ok(params) =
                    serde_json::from_value::<DidCloseTextDocumentParams>(notification.params)
                {
                    self.documents.remove(&params.text_document.uri);
                    let clear = PublishDiagnosticsParams {
                        uri: params.text_document.uri,
                        diagnostics: Vec::new(),
                        version: None,
                    };
                    let _ = self
                        .connection
                        .sender
                        .send(Message::Notification(Notification::new(
                            note::PublishDiagnostics::METHOD.into(),
                            clear,
                        )));
                    self.check_ready();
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
                if params
                    .context
                    .as_ref()
                    .is_some_and(|context| context.trigger_character.as_deref() == Some(" "))
                    && document.text[..offset as usize]
                        .trim_end()
                        .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                        .next()
                        != Some("use")
                {
                    return ok(CompletionResponse::Array(Vec::new()));
                }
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
                let help = hints::signature_help(&ix, &document.text, offset);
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
            req::DocumentColor::METHOD => {
                let params: DocumentColorParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                ok(colors::document(&document.text, &document.lines))
            }
            req::ColorPresentationRequest::METHOD => {
                let params: ColorPresentationParams = parse(request.params)?;
                ok(colors::presentation(params.color, params.range)
                    .into_iter()
                    .collect::<Vec<_>>())
            }
            req::GotoDeclaration::METHOD
            | req::GotoDefinition::METHOD
            | req::GotoTypeDefinition::METHOD => {
                let type_definition = request.method == req::GotoTypeDefinition::METHOD;
                let params: GotoDefinitionParams = parse(request.params)?;
                let uri = params
                    .text_document_position_params
                    .text_document
                    .uri
                    .clone();
                let encoding = self.encoding;
                let (document, offset) = self.at(&params.text_document_position_params)?;
                let ix = document.index();
                let destination = if type_definition {
                    nav::type_definition(&ix, offset)
                } else {
                    nav::definition(&ix, offset)
                };
                let location = match destination {
                    Some(nav::Destination::Source(span)) => Some(Location::new(
                        uri,
                        document.lines.range(&document.text, span),
                    )),
                    Some(nav::Destination::Engine(def)) => engine_location(&ix, def, encoding),
                    None => None,
                };
                ok(location.map(GotoDefinitionResponse::Scalar))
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
                    .map(|(span, _)| {
                        Location::new(uri.clone(), document.lines.range(&document.text, span))
                    })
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
                ok(nav::prepare_rename(&ix, offset).map(|span| {
                    PrepareRenameResponse::Range(document.lines.range(&document.text, span))
                }))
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
                            .map(|span| {
                                TextEdit::new(
                                    document.lines.range(&document.text, span),
                                    params.new_name.clone(),
                                )
                            })
                            .collect();
                        ok(WorkspaceEdit {
                            changes: Some(HashMap::from([(uri, edits)])),
                            ..WorkspaceEdit::default()
                        })
                    }
                    Err(nav::RenameError::NotRenamable) => Err((
                        ErrorCode::InvalidRequest,
                        "only declarations and locals can be renamed".into(),
                    )),
                    Err(nav::RenameError::Invalid(why)) => {
                        Err((ErrorCode::InvalidParams, format!("cannot rename: {why}")))
                    }
                    Err(nav::RenameError::Conflict(why)) => {
                        Err((ErrorCode::InvalidParams, format!("cannot rename: {why}")))
                    }
                }
            }
            req::DocumentSymbolRequest::METHOD => {
                let params: DocumentSymbolParams = parse(request.params)?;
                let document = self.document(&params.text_document.uri)?;
                let ix = document.index();
                let symbols = nav::symbols(&ix, &document.text);
                let convert = |s: &nav::Symbol| document_symbol(s, &document.text, &document.lines);
                ok(DocumentSymbolResponse::Nested(
                    symbols.iter().map(convert).collect(),
                ))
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
                            location: Location::new(
                                uri.clone(),
                                document.lines.range(&document.text, symbol.selection),
                            ),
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
                let actions: Vec<CodeActionOrCommand> =
                    actions::fixes(&ix, &document.text, Span::new(start, end))
                        .into_iter()
                        .map(|fix| {
                            let edits = fix
                                .edits
                                .into_iter()
                                .map(|(span, text)| {
                                    TextEdit::new(document.lines.range(&document.text, span), text)
                                })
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
                    .map(|(span, text)| {
                        TextEdit::new(document.lines.range(&document.text, span), text)
                    })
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
                        let comment = document.text[span.start as usize..].starts_with("//")
                            || document.text[span.start as usize..].starts_with("/*");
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
                ok(SemanticTokensResult::Tokens(SemanticTokens {
                    result_id: None,
                    data,
                }))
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
                ok(SemanticTokensRangeResult::Tokens(SemanticTokens {
                    result_id: None,
                    data,
                }))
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
                        kind: Some(if hint.parameter {
                            InlayHintKind::PARAMETER
                        } else {
                            InlayHintKind::TYPE
                        }),
                        text_edits: None,
                        tooltip: None,
                        padding_left: None,
                        padding_right: Some(hint.parameter),
                        data: None,
                    })
                    .collect();
                ok(hints)
            }
            _ => Err((
                ErrorCode::MethodNotFound,
                format!("unsupported request {}", request.method),
            )),
        }
    }

    fn document(&mut self, uri: &Uri) -> Result<&mut Document, (ErrorCode, String)> {
        self.documents
            .get_mut(uri)
            .ok_or((ErrorCode::InvalidParams, "document is not open".into()))
    }

    fn at(
        &mut self,
        position: &TextDocumentPositionParams,
    ) -> Result<(&mut Document, u32), (ErrorCode, String)> {
        let document = self.document(&position.text_document.uri)?;
        let offset = document.lines.offset(&document.text, position.position);
        Ok((document, offset))
    }
}

fn engine_location(
    ix: &Index,
    def: Option<crate::model::DefId>,
    encoding: Encoding,
) -> Option<Location> {
    use fluent_uri::enc::{EString, encoder::PathEncoder};
    use recs::syntax::ENGINE_SOURCE;

    static ENGINE: OnceLock<Option<(Uri, Index)>> = OnceLock::new();
    let (uri, engine) = ENGINE
        .get_or_init(|| {
            let local = std::env::current_exe().ok()?.with_file_name("engine.ecs");
            let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/syntax/engine.ecs");
            let path = [local, checkout]
                .into_iter()
                .find(|path| std::fs::read_to_string(path).is_ok_and(|text| text == ENGINE_SOURCE))?
                .canonicalize()
                .ok()?;
            let mut encoded = EString::<PathEncoder>::new();
            encoded.push(path.as_os_str().as_encoded_bytes());
            let uri = format!("file://{}", encoded.into_string()).parse().ok()?;
            Some((uri, index::build(ENGINE_SOURCE, None)))
        })
        .as_ref()?;
    let span = match def {
        Some(id) => {
            let def = ix.def(id);
            let id = match def.parent {
                Some(parent) => engine.member(engine.lookup(&ix.def(parent).name)?, &def.name)?,
                None => engine.lookup(&def.name)?,
            };
            engine.def(id).name_span
        }
        None => Span::default(),
    };
    let lines = Lines::new(ENGINE_SOURCE, encoding);
    Some(Location::new(uri.clone(), lines.range(ENGINE_SOURCE, span)))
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
        children: (!symbol.children.is_empty()).then(|| {
            symbol
                .children
                .iter()
                .map(|c| document_symbol(c, text, lines))
                .collect()
        }),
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
        D::State | D::Enum => SymbolKind::ENUM,
        D::Variant => SymbolKind::ENUM_MEMBER,
        D::Phase => SymbolKind::NAMESPACE,
        D::System | D::Handler => SymbolKind::METHOD,
        D::Field => SymbolKind::FIELD,
    }
}
