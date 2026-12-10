terraform {
  required_version = ">= 1.10.0"

  required_providers {
    cloudflare = {
      source  = "cloudflare/cloudflare"
      version = "5.30.0"
    }
  }

  backend "s3" {
    bucket = "pancake-infrastructure-state"
    key    = "pancake/browser.tfstate"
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

variable "account_id" {
  description = "Cloudflare account that owns the Pancake site and sample bucket."
  type        = string
}

variable "zone_id" {
  description = "Cloudflare zone that contains the Pancake site and sample hostname."
  type        = string
}
