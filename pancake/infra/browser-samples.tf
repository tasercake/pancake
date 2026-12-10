variable "hostname" {
  description = "Public hostname for the browser sample catalog and JPEGs."
  type        = string
  default     = "pancake-demos.penukonda.me"
}

resource "cloudflare_r2_bucket" "samples" {
  account_id    = var.account_id
  name          = "pancake-browser-samples"
  storage_class = "Standard"
}

resource "cloudflare_r2_bucket_cors" "samples" {
  account_id  = var.account_id
  bucket_name = cloudflare_r2_bucket.samples.name
  rules = [{
    allowed = {
      methods = ["GET", "HEAD"]
      origins = ["*"]
    }
  }]
}

resource "cloudflare_r2_custom_domain" "samples" {
  account_id  = var.account_id
  bucket_name = cloudflare_r2_bucket.samples.name
  zone_id     = var.zone_id
  domain      = var.hostname
  enabled     = true
  min_tls     = "1.2"

  depends_on = [cloudflare_r2_bucket_cors.samples]
}

output "bucket_name" {
  value = cloudflare_r2_bucket.samples.name
}

output "catalog_url" {
  value = "https://${cloudflare_r2_custom_domain.samples.domain}/pancake/v1/catalog.json"
}
