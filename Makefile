SHELL := /bin/bash
.DEFAULT_GOAL := help

ROOT := $(CURDIR)
UI_DIR := $(ROOT)/apps/desktop-ui
GATEWAY_BIN := $(ROOT)/target/debug/zenpie
GUI_BIN := $(ROOT)/target/debug/zenpie-gui

# 隔离开发环境配置（严禁触碰日常 3625/3626 端口与宿主机真实 ~/.zenpie）
DEV_LAB ?= /tmp/zenpie-lab/dev
INFERENCE_ADDR ?= 127.0.0.1:4625
ADMIN_ADDR ?= 127.0.0.1:4626
GUI_ARGS ?=
SCENE ?=

# macOS 默认经 in-box.sh (sandbox-exec) 隔离，非 macOS 退化为独立 HOME/ZENPIE_HOME
UNAME_S := $(shell uname -s)
ifeq ($(UNAME_S),Darwin)
  SANDBOX_RUN = LAB="$(DEV_LAB)" BOX=box ZENPIE_GATEWAY_BIN="$(GATEWAY_BIN)" "$(ROOT)/tests/scenes/in-box.sh"
else
  SANDBOX_RUN = env HOME="$(DEV_LAB)/home" ZENPIE_HOME="$(DEV_LAB)/home/.zenpie" TMPDIR="$(DEV_LAB)/tmp" ZENPIE_GATEWAY_BIN="$(GATEWAY_BIN)"
endif

.PHONY: help setup doctor dev dev-gateway dev-gui dev-tray dev-ui \
	build build-ui build-gateway build-gui \
	test check check-ui fmt fmt-check \
	gallery scene board clean clean-all

help: ## 显示可用指令与参数说明
	@printf "ZenPie 本地开发 Makefile（默认隔离端口 %s / %s，数据目录 %s）\n\n" "$(INFERENCE_ADDR)" "$(ADMIN_ADDR)" "$(DEV_LAB)"
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z0-9_-]+:.*## / {printf "  \033[36m%-15s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)
	@printf "\n常用变量覆盖示例:\n"
	@printf "  make dev GUI_ARGS=\"--theme dark --page vendors\"\n"
	@printf "  make scene SCENE=first\n"
	@printf "  make dev DEV_LAB=/tmp/zenpie-lab/custom\n"

setup: ## 自动安装 sccache 与 cargo-nextest 编译加速工具
	@"$(ROOT)/scripts/dev.sh" setup

doctor: ## 检查本机开发工具链与沙箱状态
	@"$(ROOT)/scripts/dev.sh" doctor

build-ui: ## 构建桌面前端 (apps/desktop-ui/dist)
	@if [ ! -d "$(UI_DIR)/node_modules" ]; then \
		echo "==> 安装前端依赖 (npm ci)..."; \
		(cd "$(UI_DIR)" && npm ci); \
	fi
	@echo "==> 构建桌面前端..."
	@(cd "$(UI_DIR)" && npm run build)

build-gateway: ## 构建无头网关 debug 二进制 (zenpie)
	@echo "==> 构建 zenpie-gateway (debug)..."
	@cargo build --locked -p zenpie-gateway --bin zenpie

build-gui: ## 构建桌面宿主 debug 二进制 (zenpie-gui)
	@echo "==> 构建 zenpie-gui (debug)..."
	@cargo build --locked -p zenpie-gui --bin zenpie-gui

build: build-ui ## 构建前端与双二进制 debug 产物 (zenpie + zenpie-gui)
	@echo "==> 构建 zenpie 与 zenpie-gui (debug)..."
	@cargo build --locked -p zenpie-gateway --bin zenpie -p zenpie-gui --bin zenpie-gui

dev: build ## 在隔离沙箱中一键启动本地开发版（4625/4626 网关 + 桌面主窗口）
	@set -euo pipefail; \
	mkdir -p "$(DEV_LAB)/home/.zenpie" "$(DEV_LAB)/bin" "$(DEV_LAB)/tmp"; \
	SRV_PID=""; \
	cleanup() { \
		if [ -n "$$SRV_PID" ]; then \
			kill "$$SRV_PID" 2>/dev/null || true; \
			wait "$$SRV_PID" 2>/dev/null || true; \
		fi; \
	}; \
	trap cleanup EXIT INT TERM; \
	echo "==> 启动隔离网关 ($(INFERENCE_ADDR) / $(ADMIN_ADDR))..."; \
	$(SANDBOX_RUN) "$(GATEWAY_BIN)" serve --inference-addr "$(INFERENCE_ADDR)" --admin-addr "$(ADMIN_ADDR)" > "$(DEV_LAB)/serve.log" 2>&1 & \
	SRV_PID=$$!; \
	for _ in $$(seq 100); do \
		grep -q '"event":"ready"' "$(DEV_LAB)/serve.log" && break; \
		if ! kill -0 "$$SRV_PID" 2>/dev/null; then \
			echo "错误：隔离网关启动失败，日志如下：" >&2; \
			tail -20 "$(DEV_LAB)/serve.log" >&2; \
			exit 1; \
		fi; \
		sleep 0.1; \
	done; \
	if ! grep -q '"event":"ready"' "$(DEV_LAB)/serve.log"; then \
		echo "错误：隔离网关启动超时，日志如下：" >&2; \
		tail -20 "$(DEV_LAB)/serve.log" >&2; \
		exit 1; \
	fi; \
	echo "==> 隔离网关已就绪（日志: $(DEV_LAB)/serve.log），启动桌面主窗口..."; \
	$(SANDBOX_RUN) "$(GUI_BIN)" --gateway-bin "$(GATEWAY_BIN)" $(GUI_ARGS)

dev-gateway: build-gateway ## 仅在前台启动隔离无头网关 (4625/4626)
	@mkdir -p "$(DEV_LAB)/home/.zenpie" "$(DEV_LAB)/bin" "$(DEV_LAB)/tmp"
	@echo "==> 前台启动隔离网关 ($(INFERENCE_ADDR) / $(ADMIN_ADDR)，目录: $(DEV_LAB))..."
	@$(SANDBOX_RUN) "$(GATEWAY_BIN)" serve --inference-addr "$(INFERENCE_ADDR)" --admin-addr "$(ADMIN_ADDR)"

dev-gui: build-ui build-gui ## 在隔离沙箱中启动桌面主窗口（配合 dev-gateway 使用）
	@mkdir -p "$(DEV_LAB)/home/.zenpie" "$(DEV_LAB)/bin" "$(DEV_LAB)/tmp"
	@echo "==> 启动隔离桌面主窗口 (目录: $(DEV_LAB))..."
	@$(SANDBOX_RUN) "$(GUI_BIN)" --gateway-bin "$(GATEWAY_BIN)" $(GUI_ARGS)

dev-tray: build-gui ## 在隔离沙箱中启动原生菜单栏 (zenpie-gui --tray)
	@mkdir -p "$(DEV_LAB)/home/.zenpie" "$(DEV_LAB)/bin" "$(DEV_LAB)/tmp"
	@echo "==> 启动隔离原生菜单栏 (目录: $(DEV_LAB))..."
	@$(SANDBOX_RUN) "$(GUI_BIN)" --tray $(GUI_ARGS)

dev-ui: ## 启动桌面前端 Vite 开发服务器
	@if [ ! -d "$(UI_DIR)/node_modules" ]; then \
		(cd "$(UI_DIR)" && npm ci); \
	fi
	@(cd "$(UI_DIR)" && npm run dev)

test: ## 运行 Rust 工作区全部测试（优先 cargo-nextest）
	@if command -v cargo-nextest >/dev/null 2>&1; then \
		cargo nextest run --workspace --locked --no-fail-fast --status-level fail --final-status-level pass; \
	else \
		cargo test --workspace --locked; \
	fi

check: ## 运行完整快环检查（文档、措辞、前端、隔离、Clippy、测试）
	@"$(ROOT)/scripts/dev.sh" check

check-ui: ## 仅运行前端措辞检查、lint 与构建
	@"$(ROOT)/scripts/dev.sh" check-ui

fmt: ## 格式化 Rust 代码
	@cargo fmt --all

fmt-check: ## 检查 Rust 代码格式
	@cargo fmt --all --check

gallery: ## 在隔离沙箱中生成浅/深色 + 菜单栏视觉对比板
	@"$(ROOT)/scripts/dev.sh" gallery

scene: ## 运行隔离 E2E 场景（用法：make scene SCENE=first）
	@if [ -z "$(SCENE)" ]; then \
		echo "用法: make scene SCENE=<first|model|vendor|install|offline|ext|link|ops>" >&2; \
		exit 2; \
	fi
	@"$(ROOT)/scripts/dev.sh" scene "$(SCENE)"

board: ## 生成视觉与场景验收页
	@"$(ROOT)/scripts/dev.sh" board

clean: ## 清理隔离沙箱临时目录（保留 <=12GB 的 warm target/）
	@rm -rf "$(DEV_LAB)"
	@"$(ROOT)/scripts/dev.sh" clean

clean-all: ## 深度清理：沙箱目录 + cargo clean + 前端 dist
	@rm -rf "$(DEV_LAB)" "$(UI_DIR)/dist"
	@"$(ROOT)/scripts/dev.sh" clean --all
