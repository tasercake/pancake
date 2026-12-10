terraform {
  required_version = ">= 1.10.0"

  required_providers {
    cloudflare = {
      source  = "cloudflare/cloudflare"
      version = "5.30.0"
    }
  }

  backend "s3" {
    key    = "pancake/browser-cache.tfstate"
    region = "auto"

    use_lockfile   = true
    use_path_style = true

    skip_credentials_validation = true
    skip_metadata_api_check     = true
    skip_region_validation      = true
    skip_requesting_account_id  = true
    skip_s3_checksum            = true
  }
}

variable "zone_id" {
  description = "Cloudflare zone that contains pancake.penukonda.me."
  type        = string
}

resource "cloudflare_ruleset" "cache" {
  zone_id = var.zone_id
  name    = "Zone cache rules"
  kind    = "zone"
  phase   = "http_request_cache_settings"

  rules = [{
    ref         = "pancake_runtime_cache"
    description = "Cache Pancake's fingerprinted browser runtime"
    expression  = "http.host eq \"pancake.penukonda.me\" and starts_with(http.request.uri.path, \"/runtime/\")"
    action      = "set_cache_settings"
    enabled     = true

    action_parameters = {
      cache = true
      browser_ttl = {
        mode = "respect_origin"
      }
      edge_ttl = {
        mode = "bypass_by_default"
        status_code_ttl = [{
          status_code_range = {
            from = 400
            to   = 599
          }
          value = -1 # Do not store missing assets or server errors.
        }]
      }
    }
  }]
}
