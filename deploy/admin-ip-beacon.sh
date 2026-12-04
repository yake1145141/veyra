#!/usr/bin/env bash
# Veyra 管理员 IP 上报（Linux 管理机）
# 用法: ./admin-ip-beacon.sh "http://SERVER:8787/update?token=TOKEN"
URL="${1:?用法: $0 <上报地址>}"
curl -fsS --max-time 15 "$URL" && echo || echo "上报失败"