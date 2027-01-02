//! The BRP transport using JSON-RPC over HTTP.
//!
//! Adding the [`RemoteHttpPlugin`] to your [`App`] causes Bevy to accept
//! connections over HTTP (by default, on port 15702) while your app is running.
//!
//! When `bevy_render` is enabled, a second port is available to query the render subapp.
//!
//! Clients are expected to `POST` JSON requests to the root URL; see the `client`
//! example for a trivial example of use.

#![cfg(not(target_family = "wasm"))]

#[cfg(feature = "bevy_render")]
use crate::setup_mailbox_channel;
use crate::{
    error_codes, BrpBatch, BrpError, BrpMessage, BrpRequest, BrpResponse, BrpResult, BrpSender,
    RemoteMethodKind, RemoteMethods,
};
use alloc::sync::Arc;
use anyhow::Result as AnyhowResult;
use async_channel::{Receiver, Sender};
use async_io::Async;
use bevy_app::{App, Plugin, Startup};
use bevy_ecs::resource::Resource;
#[cfg(feature = "bevy_render")]
use bevy_ecs::schedule::IntoScheduleConfigs as _;
use bevy_ecs::system::{Res, ResMut};
use bevy_log::error;
#[cfg(feature = "bevy_render")]
use bevy_render::{RenderApp, RenderStartup};
use bevy_tasks::{futures_lite::StreamExt, IoTaskPool};
use core::{
    convert::Infallible,
    net::{IpAddr, Ipv4Addr},
    pin::Pin,
    task::{Context, Poll},
};
use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use hyper::{
    body::{Body, Bytes, Frame, Incoming},
    header::{HeaderName, HeaderValue},
    server::conn::http1,
    service, Request, Response,
};
pub use hyper::{http::request::Parts, StatusCode};
use serde_json::Value;
use smol_hyper::rt::{FuturesIo, SmolTimer};
use std::{
    collections::HashMap,
    net::{TcpListener, TcpStream},
};

/// The default port that Bevy will listen on.
///
/// This value was chosen randomly.
pub const DEFAULT_PORT: u16 = 15702;

/// The default port that Bevy will listen on for the render subapp.
///
/// The render subapp is available for requests if the `bevy_render` feature is enabled.
pub const DEFAULT_RENDER_PORT: u16 = 15703;

/// The default host address that Bevy will use for its server.
pub const DEFAULT_ADDR: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));

/// A struct that holds a collection of HTTP headers.
///
/// This struct is used to store a set of HTTP headers as key-value pairs, where the keys are
/// of type [`HeaderName`] and the values are of type [`HeaderValue`].
///
#[derive(Debug, Resource, Clone)]
pub struct Headers {
    headers: HashMap<HeaderName, HeaderValue>,
}

impl Headers {
    /// Create a new instance of `Headers`.
    pub fn new() -> Self {
        Self {
            headers: HashMap::default(),
        }
    }

    /// Insert a key value pair to the `Headers` instance.
    pub fn insert(
        mut self,
        name: impl TryInto<HeaderName>,
        value: impl TryInto<HeaderValue>,
    ) -> Self {
        let Ok(header_name) = name.try_into() else {
            panic!("Invalid header name")
        };
        let Ok(header_value) = value.try_into() else {
            panic!("Invalid header value")
        };
        self.headers.insert(header_name, header_value);
        self
    }
}

impl Default for Headers {
    fn default() -> Self {
        Self::new()
    }
}

/// Decides from everything but the body of a request whether it is answered. See
/// [`RemoteHttpPlugin::with_request_check`].
type RequestCheck = Arc<dyn Fn(&Parts) -> Result<(), StatusCode> + Send + Sync>;

/// What a request has to fulfill to be answered.
#[derive(Resource, Clone, Default)]
struct RequestRules {
    check: Option<RequestCheck>,
    max_size: Option<usize>,
}

/// Add this plugin to your [`App`] to allow remote connections over HTTP to inspect and modify entities.
/// It requires the [`RemotePlugin`](super::RemotePlugin).
///
/// This BRP transport cannot be used when targeting WASM.
///
/// The defaults are:
/// - [`DEFAULT_ADDR`] : 127.0.0.1.
/// - [`DEFAULT_PORT`] : 15702.
/// - [`DEFAULT_RENDER_PORT`] : 15703. (when `bevy_render` is enabled)
///
pub struct RemoteHttpPlugin {
    /// The address that Bevy will bind to.
    address: IpAddr,
    /// The port that Bevy will listen on.
    port: u16,
    /// The port that Bevy will listen on for render subapp.
    render_port: Option<u16>,
    /// The headers that Bevy will include in its HTTP responses
    headers: Headers,
    rules: RequestRules,
}

impl Default for RemoteHttpPlugin {
    fn default() -> Self {
        Self {
            address: DEFAULT_ADDR,
            port: DEFAULT_PORT,
            render_port: Some(DEFAULT_RENDER_PORT),
            headers: Headers::new(),
            rules: RequestRules::default(),
        }
    }
}

impl Plugin for RemoteHttpPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(HostAddress(self.address))
            .insert_resource(HostPort(self.port))
            .insert_resource(HostHeaders(self.headers.clone()))
            .insert_resource(self.rules.clone())
            .add_systems(Startup, start_http_server);

        #[cfg(feature = "bevy_render")]
        {
            use bevy_ecs::schedule::common_conditions::run_once;

            let Some(render_port) = self.render_port else {
                return;
            };
            let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
                return;
            };

            render_app
                .insert_resource(HostAddress(self.address))
                .insert_resource(HostPort(render_port))
                .insert_resource(HostHeaders(self.headers.clone()))
                .insert_resource(self.rules.clone())
                .add_systems(
                    RenderStartup,
                    start_http_server
                        .run_if(run_once)
                        .after(setup_mailbox_channel),
                );
        }
    }
}

impl RemoteHttpPlugin {
    /// Set the IP address that the server will use.
    #[must_use]
    pub fn with_address(mut self, address: impl Into<IpAddr>) -> Self {
        self.address = address.into();
        self
    }
    /// Set the remote port that the server will listen on. With 0 the system chooses a free one, which
    /// [`HostPort`] holds once the server has started.
    #[must_use]
    pub fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }
    /// Set the port that the server of the render subapp will listen on, or `None` for no such server.
    #[must_use]
    pub fn with_render_port(mut self, port: Option<u16>) -> Self {
        self.render_port = port;
        self
    }
    /// Only answer the requests that `check` accepts. It sees the method, the path and the headers. Any
    /// other request gets the returned status, and its body is not read.
    ///
    /// ```
    /// # use bevy_remote::http::{RemoteHttpPlugin, StatusCode};
    /// let plugin = RemoteHttpPlugin::default().with_request_check(|request| {
    ///     match request.headers.get("Authorization") {
    ///         Some(token) if token == "Bearer secret" => Ok(()),
    ///         _ => Err(StatusCode::UNAUTHORIZED),
    ///     }
    /// });
    /// ```
    #[must_use]
    pub fn with_request_check(
        mut self,
        check: impl Fn(&Parts) -> Result<(), StatusCode> + Send + Sync + 'static,
    ) -> Self {
        self.rules.check = Some(Arc::new(check));
        self
    }
    /// Refuse requests with a body of more than `bytes` bytes. There is no limit by default.
    #[must_use]
    pub fn with_max_request_size(mut self, bytes: usize) -> Self {
        self.rules.max_size = Some(bytes);
        self
    }
    /// Set the extra headers that the response will include.
    ///
    /// ////// /// # Example
    ///
    /// ```ignore
    ///
    /// // Create CORS headers
    /// let cors_headers = Headers::new()
    ///        .insert("Access-Control-Allow-Origin", "*")
    ///        .insert("Access-Control-Allow-Headers", "Content-Type");
    ///
    /// // Create the Bevy app and add the RemoteHttpPlugin with CORS headers
    /// fn main() {
    ///     App::new()
    ///     .add_plugins(DefaultPlugins)
    ///     .add_plugins(RemotePlugin::default())
    ///     .add_plugins(RemoteHttpPlugin::default()
    ///         .with_headers(cors_headers))
    ///     .run();
    /// }
    /// ```
    #[must_use]
    pub fn with_headers(mut self, headers: Headers) -> Self {
        self.headers = headers;
        self
    }
    /// Add a single header to the response headers.
    #[must_use]
    pub fn with_header(
        mut self,
        name: impl TryInto<HeaderName>,
        value: impl TryInto<HeaderValue>,
    ) -> Self {
        self.headers = self.headers.insert(name, value);
        self
    }
}

/// A resource containing the IP address that Bevy will host on.
///
/// Currently, changing this while the application is running has no effect; this merely
/// reflects the IP address that is set during the setup of the [`RemoteHttpPlugin`].
#[derive(Debug, Resource)]
pub struct HostAddress(pub IpAddr);

/// A resource containing the port number that Bevy will listen on.
///
/// Currently, changing this while the application is running has no effect; this merely
/// reflects the host that is set during the setup of the [`RemoteHttpPlugin`]. If that is 0, this is
/// the port that the system chose, or still 0 if the server could not start.
#[derive(Debug, Resource)]
pub struct HostPort(pub u16);

/// A resource containing the headers that Bevy will include in its HTTP responses.
///
#[derive(Debug, Resource)]
struct HostHeaders(pub Headers);

/// A system that starts up the Bevy Remote Protocol HTTP server.
fn start_http_server(
    request_sender: Res<BrpSender>,
    methods: Res<RemoteMethods>,
    address: Res<HostAddress>,
    mut remote_port: ResMut<HostPort>,
    headers: Res<HostHeaders>,
    rules: Res<RequestRules>,
) {
    let bound = Async::<TcpListener>::bind((address.0, remote_port.0))
        .and_then(|listener| Ok((listener.get_ref().local_addr()?.port(), listener)));
    let listener = match bound {
        Ok((port, listener)) => {
            if remote_port.0 != port {
                remote_port.0 = port;
            }
            listener
        }
        Err(error) => {
            let (address, port) = (address.0, remote_port.0);
            error!("The remote server cannot listen on {address}, port {port}: {error}");
            return;
        }
    };
    IoTaskPool::get()
        .spawn(server_main(
            listener,
            request_sender.clone(),
            methods.clone(),
            headers.0.clone(),
            rules.clone(),
        ))
        .detach();
}

/// The Bevy Remote Protocol server main loop.
async fn server_main(
    listener: Async<TcpListener>,
    request_sender: Sender<BrpMessage>,
    methods: RemoteMethods,
    headers: Headers,
    rules: RequestRules,
) -> AnyhowResult<()> {
    listen(listener, &request_sender, &methods, &headers, &rules).await
}

async fn listen(
    listener: Async<TcpListener>,
    request_sender: &Sender<BrpMessage>,
    methods: &RemoteMethods,
    headers: &Headers,
    rules: &RequestRules,
) -> AnyhowResult<()> {
    loop {
        let (client, _) = listener.accept().await?;

        let request_sender = request_sender.clone();
        let methods = methods.clone();
        let headers = headers.clone();
        let rules = rules.clone();
        IoTaskPool::get()
            .spawn(async move {
                let _ = handle_client(client, request_sender, methods, headers, rules).await;
            })
            .detach();
    }
}

async fn handle_client(
    client: Async<TcpStream>,
    request_sender: Sender<BrpMessage>,
    methods: RemoteMethods,
    headers: Headers,
    rules: RequestRules,
) -> AnyhowResult<()> {
    http1::Builder::new()
        .timer(SmolTimer::new())
        .serve_connection(
            FuturesIo::new(client),
            service::service_fn(|request| {
                process_request_batch(request, &request_sender, &methods, &headers, &rules)
            }),
        )
        .await?;

    Ok(())
}

/// A helper function for the Bevy Remote Protocol server that handles a batch
/// of requests coming from a client.
async fn process_request_batch(
    request: Request<Incoming>,
    request_sender: &Sender<BrpMessage>,
    methods: &RemoteMethods,
    headers: &Headers,
    rules: &RequestRules,
) -> AnyhowResult<Response<BrpHttpBody>> {
    let (parts, body) = request.into_parts();
    if let Some(check) = &rules.check
        && let Err(status) = check(&parts)
    {
        return Ok(refusal(status));
    }
    let batch_bytes = match rules.max_size {
        Some(size) => match Limited::new(body, size).collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) if error.is::<LengthLimitError>() => {
                return Ok(refusal(StatusCode::PAYLOAD_TOO_LARGE));
            }
            Err(error) => return Err(anyhow::anyhow!(error)),
        },
        None => body.collect().await?.to_bytes(),
    };
    let batch: Result<BrpBatch, _> = serde_json::from_slice(&batch_bytes);

    let result = match batch {
        Ok(BrpBatch::Single(request)) => {
            let response = process_single_request(request, request_sender, methods).await?;
            match response {
                BrpHttpResponse::Complete(res) => {
                    BrpHttpResponse::Complete(serde_json::to_string(&res)?)
                }
                BrpHttpResponse::Stream(stream) => BrpHttpResponse::Stream(stream),
            }
        }
        Ok(BrpBatch::Batch(requests)) => {
            let mut responses = Vec::new();

            for request in requests {
                let response = process_single_request(request, request_sender, methods).await?;
                match response {
                    BrpHttpResponse::Complete(res) => responses.push(res),
                    BrpHttpResponse::Stream(BrpStream { id, .. }) => {
                        responses.push(BrpResponse::new(
                            id,
                            Err(BrpError {
                                code: error_codes::INVALID_REQUEST,
                                message: "Streaming can not be used in batch requests".to_string(),
                                data: None,
                            }),
                        ));
                    }
                }
            }

            BrpHttpResponse::Complete(serde_json::to_string(&responses)?)
        }
        Err(err) => {
            let err = BrpResponse::new(
                None,
                Err(BrpError {
                    code: error_codes::INVALID_REQUEST,
                    message: err.to_string(),
                    data: None,
                }),
            );

            BrpHttpResponse::Complete(serde_json::to_string(&err)?)
        }
    };

    let mut response = match result {
        BrpHttpResponse::Complete(serialized) => {
            let mut response = Response::new(BrpHttpBody::Complete(Full::new(Bytes::from(
                serialized.as_bytes().to_owned(),
            ))));
            response.headers_mut().insert(
                hyper::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            response
        }
        BrpHttpResponse::Stream(stream) => {
            let mut response = Response::new(BrpHttpBody::Stream(stream));
            response.headers_mut().insert(
                hyper::header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            response
        }
    };
    for (key, value) in &headers.headers {
        response.headers_mut().insert(key, value.clone());
    }
    Ok(response)
}

/// An empty answer to a request that is not processed. It closes the connection, as the body of the
/// request may not have been read.
fn refusal(status: StatusCode) -> Response<BrpHttpBody> {
    let mut response = Response::new(BrpHttpBody::Complete(Full::default()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(hyper::header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// A helper function for the Bevy Remote Protocol server that processes a single
/// request coming from a client.
async fn process_single_request(
    request: Value,
    request_sender: &Sender<BrpMessage>,
    methods: &RemoteMethods,
) -> AnyhowResult<BrpHttpResponse<BrpResponse, BrpStream>> {
    // Reach in and get the request ID early so that we can report it even when parsing fails.
    let id = request.as_object().and_then(|map| map.get("id")).cloned();

    let request: BrpRequest = match serde_json::from_value(request) {
        Ok(v) => v,
        Err(err) => {
            return Ok(BrpHttpResponse::Complete(BrpResponse::new(
                id,
                Err(BrpError {
                    code: error_codes::INVALID_REQUEST,
                    message: err.to_string(),
                    data: None,
                }),
            )));
        }
    };

    let watch = methods
        .get(&request.method)
        .is_some_and(|method| method.kind == RemoteMethodKind::Stream);
    let size = if watch { 8 } else { 1 };
    let (result_sender, result_receiver) = async_channel::bounded(size);

    let _ = request_sender
        .send(BrpMessage {
            method: request.method,
            params: request.params,
            sender: result_sender,
        })
        .await;

    if watch {
        Ok(BrpHttpResponse::Stream(BrpStream {
            id: request.id,
            rx: Box::pin(result_receiver),
        }))
    } else {
        let result = result_receiver.recv().await?;
        Ok(BrpHttpResponse::Complete(BrpResponse::new(
            request.id, result,
        )))
    }
}

struct BrpStream {
    id: Option<Value>,
    rx: Pin<Box<Receiver<BrpResult>>>,
}

impl Body for BrpStream {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.as_mut().rx.poll_next(cx) {
            Poll::Ready(result) => match result {
                Some(result) => {
                    let response = BrpResponse::new(self.id.clone(), result);
                    let serialized = serde_json::to_string(&response).unwrap();
                    let bytes =
                        Bytes::from(format!("data: {serialized}\n\n").as_bytes().to_owned());
                    let frame = Frame::data(bytes);
                    Poll::Ready(Some(Ok(frame)))
                }
                None => Poll::Ready(None),
            },
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.rx.is_closed()
    }
}

enum BrpHttpResponse<C, S> {
    Complete(C),
    Stream(S),
}

enum BrpHttpBody {
    Complete(Full<Bytes>),
    Stream(BrpStream),
}

impl Body for BrpHttpBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match &mut *self.get_mut() {
            BrpHttpBody::Complete(body) => Body::poll_frame(Pin::new(body), cx),
            BrpHttpBody::Stream(body) => Body::poll_frame(Pin::new(body), cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RemotePlugin;
    use bevy_app::TaskPoolPlugin;
    use bevy_ecs::system::In;
    use std::{
        io::{Read, Write},
        thread,
        time::{Duration, Instant},
    };

    fn app(plugin: RemoteHttpPlugin) -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            RemotePlugin::empty()
                .with_method_main("echo", |In(params): In<Option<Value>>| -> BrpResult {
                    Ok(params.unwrap_or_default())
                }),
            plugin.with_port(0).with_render_port(None),
        ));
        app.finish();
        app.cleanup();
        app.update();
        app
    }

    fn port(app: &App) -> u16 {
        app.world().resource::<HostPort>().0
    }

    fn send(app: &mut App, headers: &str, params: &str) -> String {
        let port = port(app);
        let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"echo","params":"{params}"}}"#);
        let request = format!(
            "POST / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len(),
        );
        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect((DEFAULT_ADDR, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        });
        let started = Instant::now();
        while !client.is_finished() && started.elapsed() < Duration::from_secs(20) {
            app.update();
            thread::sleep(Duration::from_millis(1));
        }
        client.join().unwrap()
    }

    #[test]
    fn a_free_port_is_chosen_for_each_server() {
        let mut first = app(RemoteHttpPlugin::default());
        let second = app(RemoteHttpPlugin::default());
        assert_ne!(port(&first), 0);
        assert_ne!(port(&second), 0);
        assert_ne!(port(&first), port(&second));
        let answer = send(&mut first, "", "hello");
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains(r#""result":"hello""#), "{answer}");
    }

    #[test]
    fn a_request_that_the_check_refuses_is_not_processed() {
        let plugin = RemoteHttpPlugin::default().with_request_check(|request| {
            match request.headers.get("X-Key") {
                Some(key) if key == "right" => Ok(()),
                _ => Err(StatusCode::UNAUTHORIZED),
            }
        });
        let mut app = app(plugin);
        for headers in ["", "X-Key: wrong\r\n"] {
            let answer = send(&mut app, headers, "hello");
            assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
            assert!(!answer.contains("hello"), "{answer}");
        }
        let answer = send(&mut app, "X-Key: right\r\n", "hello");
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }

    #[test]
    fn a_request_that_is_too_large_is_refused() {
        let mut app = app(RemoteHttpPlugin::default().with_max_request_size(200));
        let answer = send(&mut app, "", &"x".repeat(200));
        assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
        let answer = send(&mut app, "", "hello");
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
}
