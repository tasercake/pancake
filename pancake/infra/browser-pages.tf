locals {
  browser_hostname       = "pancake.penukonda.me"
  browser_release_branch = "pancake-web-release"
}

resource "cloudflare_pages_project" "browser" {
  account_id        = var.account_id
  name              = "pancake"
  production_branch = local.browser_release_branch

  build_config = {
    build_command   = ""
    destination_dir = "public"
    root_dir        = ""
  }

  source = {
    type = "github"
    config = {
      owner                          = "bureauofmissingtools"
      repo_name                      = "pancake"
      production_branch              = local.browser_release_branch
      production_deployments_enabled = true
      preview_deployment_setting     = "none"
    }
  }
}

resource "cloudflare_pages_domain" "browser" {
  account_id   = var.account_id
  project_name = cloudflare_pages_project.browser.name
  name         = local.browser_hostname
}

data "cloudflare_dns_records" "browser" {
  zone_id = var.zone_id
  name    = { exact = local.browser_hostname }
  type    = "CNAME"
}

resource "cloudflare_dns_record" "browser" {
  zone_id = var.zone_id
  name    = local.browser_hostname
  type    = "CNAME"
  content = "pancake-acf.pages.dev"
  proxied = true
  ttl     = 1
}

import {
  to = cloudflare_pages_project.browser
  id = "${var.account_id}/pancake"
}

import {
  to = cloudflare_pages_domain.browser
  id = "${var.account_id}/pancake/${local.browser_hostname}"
}

import {
  to = cloudflare_dns_record.browser
  id = "${var.zone_id}/${one(data.cloudflare_dns_records.browser.result).id}"
}
