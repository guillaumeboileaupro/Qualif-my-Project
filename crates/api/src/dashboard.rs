//! Pages du dashboard (T13), embarquées dans le binaire. Elles ne contiennent aucune donnée : tout
//! passe par l'API, avec le jeton saisi par l'utilisateur.
//!
//! Les textes affichés viennent de dépôts non fiables. La politique de contenu interdit tout script
//! en ligne, toute ressource distante et l'injection de HTML depuis JavaScript (Trusted Types).

use axum::{
    Router,
    http::{HeaderName, HeaderValue, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
                   img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
                   frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'";

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const SVG: &str = "image/svg+xml";
const WOFF2: &str = "font/woff2";

fn page(content_type: &'static str, body: &'static [u8]) -> Response {
    let headers: [(HeaderName, HeaderValue); 5] = [
        (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
        (
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        ),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
        (
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
    ];
    (headers, body).into_response()
}

fn file(content_type: &'static str, body: &'static [u8]) -> MethodRouter {
    get(move || async move { page(content_type, body) })
}

macro_rules! embedded {
    ($name:literal) => {
        include_bytes!(concat!("../../../frontend/", $name))
    };
}

pub(crate) fn routes() -> Router {
    Router::new()
        .route("/", file(HTML, embedded!("index.html")))
        .route("/favicon.svg", file(SVG, embedded!("favicon.svg")))
        .route("/ui/style.css", file(CSS, embedded!("style.css")))
        .route("/ui/app.js", file(JS, embedded!("app.js")))
        .route("/ui/api.js", file(JS, embedded!("api.js")))
        .route("/ui/dom.js", file(JS, embedded!("dom.js")))
        .route("/ui/campaign.js", file(JS, embedded!("campaign.js")))
        .route(
            "/ui/mono-regular.woff2",
            file(WOFF2, embedded!("fonts/JetBrainsMono-Regular.woff2")),
        )
        .route(
            "/ui/mono-bold.woff2",
            file(WOFF2, embedded!("fonts/JetBrainsMono-Bold.woff2")),
        )
}
