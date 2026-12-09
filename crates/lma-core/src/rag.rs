use std::cmp::Ordering;

pub const CHUNK_CHARS: usize = 600;

pub fn chunk(text: &str, target: usize) -> Vec<String> {
    if target == 0 {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, chunks: &mut Vec<String>| {
        let t = cur.trim();
        if !t.is_empty() {
            chunks.push(t.to_owned());
        }
        cur.clear();
    };
    for para in text.split("\n\n") {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        if para.chars().count() > target {
            flush(&mut cur, &mut chunks);
            for piece in split_long(para, target) {
                chunks.push(piece);
            }
            continue;
        }
        if cur.chars().count() + para.chars().count() + 2 > target && !cur.is_empty() {
            flush(&mut cur, &mut chunks);
        }
        if !cur.is_empty() {
            cur.push_str("\n\n");
        }
        cur.push_str(para);
    }
    flush(&mut cur, &mut chunks);
    chunks
}

fn split_long(para: &str, target: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for sentence in para.split_inclusive(['.', '!', '?', '\n']) {
        if sentence.chars().count() > target {
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_owned());
                cur.clear();
            }
            let mut piece = String::new();
            for c in sentence.chars() {
                piece.push(c);
                if piece.chars().count() >= target {
                    out.push(piece.trim().to_owned());
                    piece.clear();
                }
            }
            if !piece.trim().is_empty() {
                cur = piece;
            }
            continue;
        }
        if cur.chars().count() + sentence.chars().count() > target && !cur.trim().is_empty() {
            out.push(cur.trim().to_owned());
            cur.clear();
        }
        cur.push_str(sentence);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_owned());
    }
    out.retain(|p| !p.is_empty());
    out
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

pub fn retrieve(chunks: &[String], scores: &[f32], budget: usize) -> String {
    if chunks.is_empty() || budget == 0 {
        return String::new();
    }
    if scores.len() != chunks.len() {
        return crate::context::head(&chunks.join("\n\n"), budget).into_owned();
    }
    let sep = "\n\n";
    let sep_len = sep.chars().count();
    let mut ranked: Vec<usize> = (0..chunks.len()).collect();
    ranked.sort_by(|&a, &b| scores[b].partial_cmp(&scores[a]).unwrap_or(Ordering::Equal));

    let mut chosen = Vec::new();
    let mut used = 0usize;
    for &i in &ranked {
        let add = chunks[i].chars().count() + if chosen.is_empty() { 0 } else { sep_len };
        if used + add <= budget {
            chosen.push(i);
            used += add;
        }
    }
    if chosen.is_empty() {
        return crate::context::head(&chunks[ranked[0]], budget).into_owned();
    }
    chosen.sort_unstable();
    chosen.iter().map(|&i| chunks[i].as_str()).collect::<Vec<_>>().join(sep)
}

#[derive(serde::Serialize)]
struct EmbedReq<'a> {
    model: &'a str,
    input: &'a [String],
}

#[derive(serde::Deserialize)]
struct EmbedResp {
    embeddings: Vec<Vec<f32>>,
}

pub async fn embed(root: &str, model: &str, input: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let url = format!("{}/api/embed", root.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let resp = client
        .post(&url)
        .json(&EmbedReq { model, input })
        .send()
        .await?
        .error_for_status()?
        .json::<EmbedResp>()
        .await?;
    anyhow::ensure!(
        resp.embeddings.len() == input.len(),
        "embedder returned {} vectors for {} inputs",
        resp.embeddings.len(),
        input.len()
    );
    Ok(resp.embeddings)
}

fn doc_key(model: &str, doc: &str) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(doc.as_bytes());
    let short: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{model}:{short}")
}

type Embedded = std::sync::Arc<Vec<(String, Vec<f32>)>>;

#[derive(Default)]
pub struct Store {
    docs: std::sync::Mutex<std::collections::HashMap<String, Embedded>>,
}

impl Store {
    pub async fn embedded(
        &self,
        root: &str,
        model: &str,
        doc: &str,
        chunk_target: usize,
    ) -> Option<Embedded> {
        let key = doc_key(model, doc);
        if let Some(e) = self.docs.lock().expect("rag store lock").get(&key).cloned() {
            return Some(e);
        }
        let chunks = chunk(doc, chunk_target);
        if chunks.len() < 2 {
            return None;
        }
        let vecs = embed(root, model, &chunks).await.ok()?;
        if vecs.len() != chunks.len() {
            return None;
        }
        let pairs: Embedded = std::sync::Arc::new(chunks.into_iter().zip(vecs).collect());
        self.docs.lock().expect("rag store lock").insert(key, pairs.clone());
        Some(pairs)
    }

    pub async fn focus(
        &self,
        root: &str,
        model: &str,
        doc: &str,
        query: &str,
        chunk_target: usize,
        budget: usize,
    ) -> Option<String> {
        if doc.trim().is_empty() || query.trim().is_empty() || budget == 0 {
            return None;
        }
        let embedded = self.embedded(root, model, doc, chunk_target).await?;
        let qvec = embed(root, model, std::slice::from_ref(&query.to_owned()))
            .await
            .ok()?
            .into_iter()
            .next()?;
        Some(rank(&embedded, &qvec, budget))
    }
}

pub fn rank(embedded: &[(String, Vec<f32>)], qvec: &[f32], budget: usize) -> String {
    let chunks: Vec<String> = embedded.iter().map(|(c, _)| c.clone()).collect();
    let scores: Vec<f32> = embedded.iter().map(|(_, v)| cosine(qvec, v)).collect();
    retrieve(&chunks, &scores, budget)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunking_keeps_paragraphs_whole_until_the_target_then_splits() {
        let text = "Alpha one.\n\nBeta two.\n\nGamma three.";
        let c = chunk(text, 20);
        assert!(c.len() >= 2, "three short paras pack into a couple of chunks: {c:?}");
        let joined = c.join(" ");
        for w in ["Alpha", "Beta", "Gamma"] {
            assert!(joined.contains(w), "{w} lost: {c:?}");
        }
        for ch in &c {
            assert!(ch.chars().count() <= 24, "chunk over target: {ch:?}");
        }
    }

    #[test]
    fn a_paragraph_longer_than_the_target_is_hard_split() {
        let text = "x".repeat(250);
        let c = chunk(&text, 100);
        assert!(c.len() >= 3, "250 chars at target 100 → 3+ chunks: {}", c.len());
        assert_eq!(c.concat().chars().count(), 250, "nothing lost");
        for ch in &c {
            assert!(ch.chars().count() <= 100, "piece over target");
        }
    }

    #[test]
    fn cosine_is_one_for_parallel_zero_for_orthogonal_minus_one_for_opposite() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert!((cosine(&[1.0, 0.0], &[-1.0, 0.0]) + 1.0).abs() < 1e-6);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), 0.0, "zero vector is safe");
        assert_eq!(cosine(&[1.0], &[1.0, 0.0]), 0.0, "length mismatch is safe");
    }

    #[test]
    fn retrieve_takes_the_top_scoring_chunks_within_budget_in_reading_order() {
        let chunks =
            vec!["a".repeat(100), "b".repeat(100), "c".repeat(100), "d".repeat(100)];
        let scores = vec![0.1, 0.9, 0.5, 0.2];
        let got = retrieve(&chunks, &scores, 250);
        assert!(got.contains(&"b".repeat(100)) && got.contains(&"c".repeat(100)));
        assert!(!got.contains(&"a".repeat(100)) && !got.contains(&"d".repeat(100)));
        assert!(
            got.find(&"b".repeat(100)) < got.find(&"c".repeat(100)),
            "kept in original order, not score order"
        );
    }

    #[test]
    fn retrieve_falls_back_to_a_head_when_even_the_best_chunk_overflows() {
        let chunks = vec!["z".repeat(500)];
        let got = retrieve(&chunks, &[0.9], 100);
        assert!(got.starts_with(&"z".repeat(100)), "keeps the budget's worth of the best chunk");
        assert!(got.contains("the rest is cut"), "marks the truncation like the plain head does");
    }

    #[test]
    fn retrieve_with_a_generous_budget_returns_everything_in_order() {
        let chunks = vec!["one".to_owned(), "two".to_owned(), "three".to_owned()];
        let got = retrieve(&chunks, &[0.2, 0.9, 0.5], 1000);
        assert_eq!(got, "one\n\ntwo\n\nthree");
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn kw(s: &str, w: &str) -> f32 {
        if s.to_lowercase().contains(w) { 1.0 } else { 0.0 }
    }

    async fn embed_server(seen_inputs: Arc<AtomicUsize>) -> String {
        use axum::routing::post;
        let app = axum::Router::new().route(
            "/api/embed",
            post(move |body: axum::Json<serde_json::Value>| {
                let seen = seen_inputs.clone();
                async move {
                    let inputs =
                        body.0["input"].as_array().cloned().unwrap_or_default();
                    seen.fetch_add(inputs.len(), Ordering::SeqCst);
                    let vecs: Vec<[f32; 3]> = inputs
                        .iter()
                        .map(|v| {
                            let s = v.as_str().unwrap_or("");
                            [kw(s, "kafka"), kw(s, "redis"), kw(s, "postgres")]
                        })
                        .collect();
                    axum::Json(serde_json::json!({ "embeddings": vecs }))
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn focus_returns_the_chunk_that_matches_the_query_and_caches_the_doc() {
        let seen = Arc::new(AtomicUsize::new(0));
        let root = embed_server(seen.clone()).await;
        let store = Store::default();
        let doc = "I worked with Kafka for streaming.\n\nI used Redis for caching.\n\nPostgres was the store.";
        let got = store.focus(&root, "m", doc, "tell me about kafka", 40, 45).await.unwrap();
        assert!(got.to_lowercase().contains("kafka"), "the relevant chunk is picked: {got}");
        assert!(
            !got.to_lowercase().contains("redis") && !got.to_lowercase().contains("postgres"),
            "the irrelevant chunks are left out at this budget: {got}"
        );
        assert_eq!(seen.load(Ordering::SeqCst), 4, "3 chunks + 1 query embedded once");

        let _ = store.focus(&root, "m", doc, "and redis?", 40, 45).await.unwrap();
        assert_eq!(seen.load(Ordering::SeqCst), 5, "second query reuses the cached chunk vectors");
    }

    #[tokio::test]
    async fn focus_reaches_a_needle_past_the_point_plain_truncation_would_cut() {
        let seen = Arc::new(AtomicUsize::new(0));
        let root = embed_server(seen.clone()).await;
        let store = Store::default();
        let filler = "Redis caching notes and unrelated context.\n\n".repeat(20);
        let doc = format!("{filler}\n\nMy deep Kafka streaming experience is here.");
        let budget = 120;

        let truncated = crate::context::head(&doc, budget);
        assert!(
            !truncated.to_lowercase().contains("kafka"),
            "the Kafka line sits past the truncation point, so plain head() never reaches it"
        );

        let got = store
            .focus(&root, "m", &doc, "what about kafka", 60, budget)
            .await
            .expect("the embedder is up");
        assert!(
            got.to_lowercase().contains("kafka"),
            "retrieval pulls the relevant chunk forward where truncation dropped it: {got}"
        );
    }

    #[tokio::test]
    async fn focus_is_none_when_the_embedder_is_unreachable() {
        let store = Store::default();
        let doc = "one thing here.\n\nanother thing there.";
        let got = store.focus("http://127.0.0.1:1", "m", doc, "q", 20, 40).await;
        assert!(got.is_none(), "a dead embedder falls back to None so the caller keeps truncation");
    }
}
