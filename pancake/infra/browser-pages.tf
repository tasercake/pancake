locals {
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
      owner                          = "tasercake"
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
  name         = "pancake.penukonda.me"
}

import {
  to = cloudflare_pages_project.browser
  id = "${var.account_id}/pancake"
}

import {
  to = cloudflare_pages_domain.browser
  id = "${var.account_id}/pancake/pancake.penukonda.me"
}
