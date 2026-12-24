use super::*;

/// The editor invalidates its local binding on either stop event, then
/// reopens the buffer immediately if the replacement is already running.
#[gpui::test]
fn restarting_reopens_each_editors_document_once(cx: &mut gpui::TestAppContext) {
    let project = temp_project("restart");
    let file = project.join("unsaved.tl");
    let service = cx.new(LanguageServers::new);
    let server = service.update(cx, |service, cx| {
        service.project_root = Some(project.clone());
        service.ensure_server(
            &LANGUAGE,
            &SPEC,
            project.clone(),
            ServerSettings::default(),
            cx,
        )
    });
    let subscribe_editor = |cx: &mut gpui::TestAppContext| {
        let server = server.clone();
        let file = file.clone();
        cx.update(|cx| {
            cx.subscribe(&service, move |_, event: &LanguageServersEvent, cx| {
                if let LanguageServersEvent::Server {
                    event:
                        ServerEvent::StatusChanged(ServerStatus::Stopped) | ServerEvent::Stopped(_),
                    ..
                } = event
                {
                    server
                        .read(cx)
                        .did_open_file(&file, "unsaved", "tl")
                        .unwrap();
                }
            })
        })
    };
    let _first = subscribe_editor(cx);
    let _second = subscribe_editor(cx);
    server.update(cx, |server, cx| server.restart(cx));
    server.read_with(cx, |server, _| {
        assert!(server.is_document_open(&file));
        server.did_close_file(&file).unwrap();
        assert!(server.is_document_open(&file));
        server.did_close_file(&file).unwrap();
        assert!(!server.is_document_open(&file));
    });
    let _ = std::fs::remove_dir_all(project);
}
