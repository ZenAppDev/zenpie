use super::*;

pub(super) async fn run_m6_to_m12(
    p: &mut Plugin,
    eng: &Engine,
    linker: &Linker<HostState>,
    module: &Module,
    small: &[u8],
    fat: &[u8],
) {
    // ---------------- M6 流式改写
    let events = 2000;
    println!("## M6 provider.call 流式改写（{events} 个 SSE 事件，提前返回 + 背压管道）\n");
    p.store.data_mut().sse = std::sync::Arc::new((0..events).map(sse_event).collect());
    let args = serde_json::to_vec(&json!({"provider-id": "openai", "cred": {}, "req": {
        "method": "POST", "url": "https://api.openai.com/v1/chat/completions", "headers": [], "body": null, "timeout-ms": null}}))
    .unwrap();
    let mut rows = Vec::new();
    for _ in 0..5 {
        let (tx, rx) = oneshot::channel::<(Vec<u8>, Option<mpsc::Receiver<Vec<u8>>>)>();
        let start = Instant::now();
        let consumer = async move {
            let (_early, pipe) = rx.await.unwrap();
            let ttfb_head = start.elapsed();
            let mut pipe = pipe.unwrap();
            let mut first = None;
            let (mut n, mut bytes) = (0, 0);
            while let Some(c) = pipe.recv().await {
                first.get_or_insert(start.elapsed());
                n += 1;
                bytes += c.len();
            }
            (ttfb_head, first.unwrap(), n, bytes, start.elapsed())
        };
        let (res, (head, first, n, bytes, total)) = tokio::join!(
            call_export(
                p,
                "zenpie:plugin/provider@0.1.0#call",
                &args,
                CallOpts::default(),
                Some(tx)
            ),
            consumer
        );
        let (_, st) = res.unwrap();
        rows.push((head, first, n, bytes, total, st));
    }
    let (head, first, n, bytes, total, st) = rows.pop().unwrap();
    // 基线 A：宿主直通（同样每块挂起一次、经同样的 channel）
    let chunks: Vec<Vec<u8>> = (0..events).map(sse_event).collect();
    let t = Instant::now();
    {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(16);
        let prod = async {
            for c in chunks.iter().cloned() {
                tokio::task::yield_now().await;
                tx.send(c).await.unwrap();
            }
            drop(tx);
        };
        let cons = async { while rx.recv().await.is_some() {} };
        tokio::join!(prod, cons);
    }
    let passthrough = t.elapsed();
    // 基线 B：原生改写（同样的 transform 逻辑）
    let t = Instant::now();
    for c in &chunks {
        let s = std::str::from_utf8(c).unwrap().trim();
        std::hint::black_box(native_transform(s.strip_prefix("data: ").unwrap()));
    }
    let native = t.elapsed();
    println!(
        "- 响应头提前返回耗时 {:.0} µs，首个改写块到达 {:.0} µs",
        us(head),
        us(first)
    );
    println!(
        "- 共 {n} 块 / {} KB，总耗时 {:.1} ms → {:.2} µs/事件；fuel/事件 {}，挂起 {} 次",
        bytes / 1024,
        total.as_secs_f64() * 1e3,
        us(total) / events as f64,
        st.fuel / events as u64,
        st.suspends
    );
    println!(
        "- 基线·宿主直通：{:.2} µs/事件；基线·原生改写：{:.2} µs/事件",
        us(passthrough) / events as f64,
        us(native) / events as f64
    );
    println!(
        "- wasmi 改写相对直通的附加开销：{:.2} µs/事件\n",
        (us(total) - us(passthrough)) / events as f64
    );

    // ---------------- M7 fuel 标定
    println!("## M7 fuel 与墙钟换算（compute：JSON 序列化 + 解析）\n");
    let doc: serde_json::Map<String, Value> = (0..60)
        .map(|i| (format!("field_{i}"), json!({"n": i, "s": "x".repeat(16)})))
        .collect();
    for rounds in [100, 1000] {
        let args = serde_json::to_vec(&json!({"rounds": rounds, "doc": doc})).unwrap();
        let t = Instant::now();
        let (_, st) = call_export(
            p,
            "zenpie:spike#compute",
            &args,
            CallOpts::default(),
            None,
        )
        .await
        .unwrap();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        println!(
            "- rounds={rounds}：{ms:.1} ms，fuel {}，≈ {:.1} M fuel/ms",
            st.fuel,
            st.fuel as f64 / ms / 1e6
        );
    }
    // 单个大分片跑死循环：分片用尽即按超时终止，得到纯计算的 fuel 速率
    let mut spin = Plugin::new(eng, linker, module);
    let spin_fuel = 300_000_000u64;
    let t = Instant::now();
    let r = call_export(
        &mut spin,
        "zenpie:spike#spin",
        b"{}",
        CallOpts {
            slice: spin_fuel,
            deadline: Duration::ZERO,
        },
        None,
    )
    .await;
    let ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "- spin 死循环：{} M fuel 用时 {ms:.1} ms，≈ {:.1} M fuel/ms（结果 {:?}）\n",
        spin_fuel / 1_000_000,
        spin_fuel as f64 / ms / 1e6,
        r.err()
    );

    // ---------------- M8 fuel 分片抢占
    println!(
        "## M8 fuel 分片抢占（current_thread 运行时，spin 死循环 + 同线程另一实例每 1 ms 调一次 flush）\n"
    );
    println!(
        "| 分片 fuel | spin 被终止耗时（超时 200 ms） | 分片数 | 旁路任务 应醒→完成 中位 / p95 / 最大（µs） |\n| --- | --- | --- | --- |"
    );
    {
        // 基线：没有 spin 时旁路任务的「应醒→完成」延迟（主要是 tokio 定时器 1 ms 粒度）
        let mut other = Plugin::new(eng, linker, module);
        let t = Instant::now();
        let mut lat = Vec::new();
        while t.elapsed() < Duration::from_millis(250) {
            let due = Instant::now() + Duration::from_millis(1);
            tokio::time::sleep_until(due.into()).await;
            call_export(
                &mut other,
                "zenpie:plugin/observer@0.1.0#flush",
                b"{}",
                CallOpts::default(),
                None,
            )
            .await
            .unwrap();
            lat.push(us(due.elapsed()));
        }
        let (m, p95, max) = stats(lat);
        println!("| 无 spin（基线） | — | — | {m:.0} / {p95:.0} / {max:.0} |");
    }
    for slice in [100_000u64, 1_000_000, 10_000_000, 1_000_000_000] {
        let mut spin = Plugin::new(eng, linker, module);
        let mut other = Plugin::new(eng, linker, module);
        let opts = CallOpts {
            slice,
            deadline: Duration::from_millis(200),
        };
        let t = Instant::now();
        let spin_fut = async {
            let r = call_export(&mut spin, "zenpie:spike#spin", b"{}", opts, None).await;
            (t.elapsed(), r)
        };
        // 旁路任务：每 1 ms 定时醒来调一次 flush；记录「应醒时刻 → 调用完成」的总延迟，
        // 其中包含被 spin 占住线程而推迟调度的时间。
        let probe = async {
            let mut lat = Vec::new();
            while t.elapsed() < Duration::from_millis(250) {
                let due = Instant::now() + Duration::from_millis(1);
                tokio::time::sleep_until(due.into()).await;
                call_export(
                    &mut other,
                    "zenpie:plugin/observer@0.1.0#flush",
                    b"{}",
                    CallOpts::default(),
                    None,
                )
                .await
                .unwrap();
                lat.push(us(due.elapsed()));
            }
            lat
        };
        let ((elapsed, r), lat) = tokio::join!(spin_fut, probe);
        let (verdict, slices) = match &r {
            Err(CallError::Timeout(n)) => ("Timeout".to_owned(), *n),
            other => (format!("{other:?}"), 0),
        };
        let (m, p95, max) = stats(lat);
        println!(
            "| {slice} | {:.1} ms（{verdict}） | {slices} | {m:.0} / {p95:.0} / {max:.0} |",
            elapsed.as_secs_f64() * 1e3
        );
    }
    println!();

    // ---------------- M9 panic 与实例作废
    println!("## M9 panic → 陷阱\n");
    let mut victim = Plugin::new(eng, linker, module);
    let r = call_export(
        &mut victim,
        "zenpie:spike#panic",
        b"{}",
        CallOpts::default(),
        None,
    )
    .await;
    println!("- 调用结果：{:?}", r.err());
    println!(
        "- panic hook 经 log 导入带回的信息：{:?}",
        victim.store.data().logs.last()
    );
    let mut fresh = Plugin::new(eng, linker, module);
    let ok = call_export(
        &mut fresh,
        "zenpie:plugin/observer@0.1.0#flush",
        b"{}",
        CallOpts::default(),
        None,
    )
    .await
    .is_ok();
    println!(
        "- 作废后从同一 Module 重新实例化并调用：{}\n",
        if ok { "成功" } else { "失败" }
    );

    // ---------------- M10 重入探针
    println!("## M10 重入探针：插件挂起期间宿主调用同一实例的 zenpie_alloc\n");
    let mut q = Plugin::new(eng, linker, module);
    let args = serde_json::to_vec(&json!({"n": 1, "sleep": true})).unwrap();
    q.store.set_fuel(u64::MAX / 2).unwrap();
    let ptr = q.alloc.call(&mut q.store, (args.len() as i32, 1)).unwrap();
    let mem = q.store.data().memory.unwrap();
    mem.write(&mut q.store, ptr as usize, &args).unwrap();
    let func = q
        .instance
        .get_func(&q.store, "zenpie:spike#bench-json-imports")
        .unwrap();
    let mut out = [Val::I64(0)];
    let rc = func
        .call_resumable(
            &mut q.store,
            &[Val::I32(ptr), Val::I32(args.len() as i32)],
            &mut out,
        )
        .unwrap();
    match rc {
        ResumableCall::HostTrap(h) => {
            let re = q.alloc.call(&mut q.store, (64, 1));
            println!(
                "- 挂起期间调用 zenpie_alloc：{:?}",
                re.as_ref().map_err(|e| e.to_string())
            );
            q.store.data_mut().pending = None;
            let resumed = h.resume(&mut q.store, &[Val::I64(0)], &mut out);
            println!(
                "- 随后恢复原调用：{}",
                match resumed {
                    Ok(ResumableCall::Finished) => "正常完成".to_owned(),
                    Ok(_) => "再次挂起".to_owned(),
                    Err(e) => format!("失败：{e}"),
                }
            );
        }
        _ => println!("- 未按预期挂起"),
    }
    println!();

    // ---------------- M11 实例内存占用
    println!("## M11 实例内存占用（100 个实例，各调一次 flush）\n");
    let stack256 = std::fs::read("../artifacts/guest-small-stack256k.wasm").ok();
    for (label, bytes) in [
        ("默认栈 1 MiB", Some(small.to_vec())),
        ("-zstack-size=256 KiB", stack256),
    ] {
        let Some(bytes) = bytes else { continue };
        let m = Module::new(eng, &bytes).unwrap();
        let before = rss_kb();
        let mut pool = Vec::new();
        let mut lin = 0;
        for _ in 0..100 {
            let mut x = Plugin::new(eng, linker, &m);
            call_export(
                &mut x,
                "zenpie:plugin/observer@0.1.0#flush",
                b"{}",
                CallOpts::default(),
                None,
            )
            .await
            .unwrap();
            lin += x.store.data().memory.unwrap().data_size(&x.store);
            pool.push(x);
        }
        let after = rss_kb();
        println!(
            "- {label}：线性内存 {} KB/实例；进程 RSS 增量 {} KB/实例",
            lin / 1024 / 100,
            after.saturating_sub(before) / 100
        );
        drop(pool);
    }
    println!();

    // ---------------- M12 大模块功能冒烟
    let eng = engine(CompilationMode::LazyTranslation);
    let linker = build_linker(&eng);
    let fat_module = Module::new(&eng, fat).unwrap();
    let mut fp = Plugin::new(&eng, &linker, &fat_module);
    let args = serde_json::to_vec(
        &json!({"pattern": r"\btoken\d+\b", "text": "a token1 b token22 c tokenx"}),
    )
    .unwrap();
    let t = Instant::now();
    let (r, _) = call_export(
        &mut fp,
        "zenpie:spike#regex",
        &args,
        CallOpts::default(),
        None,
    )
    .await
    .unwrap();
    println!(
        "## M12 大模块冒烟\n\n- guest-fat regex 首调用（含懒翻译）：{:.0} µs，结果 {}",
        us(t.elapsed()),
        String::from_utf8_lossy(&r.unwrap())
    );
}
