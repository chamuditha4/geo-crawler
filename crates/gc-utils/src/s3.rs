//! Python: `bt.upload_to_s3` / `bt.download_from_s3` (feature `s3`).

use crate::bt::append_output_if_needed;
use crate::{Error, Result};
use std::path::Path;

fn content_type(file: &str) -> Option<&'static str> {
    let ext = Path::new(file)
        .extension()?
        .to_string_lossy()
        .to_lowercase();
    Some(match ext.as_str() {
        "csv" => "text/csv",
        "json" => "application/json",
        "zip" => "application/zip",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "html" => "text/html",
        "txt" => "text/plain",
        "dmg" => "application/x-apple-diskimage",
        "exe" => "application/x-msdownload",
        "deb" => "application/vnd.debian.binary-package",
        "rpm" => "application/x-rpm",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

fn credentials_message(key: &str, secret: &str) -> &'static str {
    match (key.is_empty(), secret.is_empty()) {
        (true, true) => "AWS access key ID and secret access key are missing.",
        (true, false) => "AWS access key ID is missing.",
        _ => "AWS secret access key is missing.",
    }
}

async fn client(key: &str, secret: &str, region: &str) -> aws_sdk_s3::Client {
    let creds = aws_sdk_s3::config::Credentials::new(key, secret, None, None, "geocrawler");
    let cfg = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .credentials_provider(creds)
        .region(aws_config::Region::new(region.to_string()))
        .load()
        .await;
    aws_sdk_s3::Client::new(&cfg)
}

/// Python: `upload_to_s3(file_name, bucket_name, access_key_id, secret_access_key, object_name=None)`.
/// Returns the object URL.
pub async fn upload_to_s3(
    file_name: &str,
    bucket_name: &str,
    access_key_id: &str,
    secret_access_key: &str,
    object_name: Option<&str>,
) -> Result<String> {
    let mut file = file_name.to_string();
    if !Path::new(&file).exists() {
        let alt = append_output_if_needed(&file);
        if !Path::new(&alt).exists() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{file_name} not found. Unable to upload to S3."),
            )));
        }
        file = alt;
    }
    if access_key_id.is_empty() || secret_access_key.is_empty() {
        return Err(Error::Value(
            credentials_message(access_key_id, secret_access_key).into(),
        ));
    }
    let object = object_name
        .map(String::from)
        .or_else(|| {
            Path::new(&file)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let body = aws_sdk_s3::primitives::ByteStream::from_path(&file)
        .await
        .map_err(|e| Error::Runtime(e.to_string()))?;
    let mut req = client(access_key_id, secret_access_key, "us-east-1")
        .await
        .put_object()
        .bucket(bucket_name)
        .key(&object)
        .body(body);
    if let Some(ct) = content_type(&file) {
        req = req.metadata("Content-Type", ct);
    }
    req.send()
        .await
        .map_err(|e| Error::Runtime(e.to_string()))?;
    println!("Successfully uploaded file");
    Ok(format!("https://{bucket_name}.s3.amazonaws.com/{object}"))
}

/// Python: `download_from_s3(file_name, object_name, bucket_name, access_key_id, secret_access_key, region_name)`.
/// Returns `true` on success; prints the same messages as Python and returns `false` on failure.
pub async fn download_from_s3(
    file_name: &str,
    object_name: &str,
    bucket_name: &str,
    access_key_id: &str,
    secret_access_key: &str,
    region_name: &str,
) -> Result<bool> {
    let path = std::path::absolute(file_name)?;
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let c = client(access_key_id, secret_access_key, region_name).await;
    match c
        .get_object()
        .bucket(bucket_name)
        .key(object_name)
        .send()
        .await
    {
        Ok(out) => match out.body.collect().await {
            Ok(bytes) => {
                std::fs::write(&path, bytes.into_bytes())?;
                println!(
                    "Successfully downloaded object \"{object_name}\" to {}",
                    path.display()
                );
                Ok(true)
            }
            Err(e) => {
                println!("An unexpected error occurred: {e}");
                Ok(false)
            }
        },
        Err(e) => {
            if e.as_service_error().is_some_and(|s| s.is_no_such_key()) {
                println!("The object does not exist.");
            } else {
                println!("An error occurred: {e}");
            }
            Ok(false)
        }
    }
}
