//! # Server
//!
//! Servidor principal do compositor Firefly.

use alloc::vec::Vec;
use gfx_types::geometry::{Point, Rect, Size};
use gfx_types::window::WindowState;
use redpowder::input::KeyCode;
use crate::ui::decoration::BUTTON;
use super::state::Resize;
use gfx_types::display::DisplayInfo;
use gfx_types::window::LayerType;
use redpowder::graphics::get_info;
use redpowder::ipc::Port;
use redpowder::syscall::SysResult;
use redpowder::window::{
    lifecycle_events, opcodes, DestroyWindowRequest, RegisterTaskbarRequest, WindowOpRequest,
    COMPOSITOR_PORT, MAX_MSG_SIZE,
};

use crate::input::InputManager;
use crate::render::RenderEngine;

use super::dispatch::{dispatch_key_event, dispatch_mouse_event, send_lifecycle_event};
use super::handlers;
use super::protocol::{ClientPort, InputUpdateRequest};
use super::state::{ClickState, DragState, MouseState};

// =============================================================================
// CONSTANTES
// =============================================================================

/// Intervalo entre frames (ms) - ~60 FPS.
const FRAME_INTERVAL_MS: u64 = 16;

// =============================================================================
// SERVER
// =============================================================================

/// Servidor principal do compositor Firefly.
pub struct Server {
    /// Porta IPC para receber requisições.
    port: Port,
    /// Motor de renderização.
    render_engine: RenderEngine,
    /// Gerenciador de input.
    input: InputManager,
    /// Servidor está rodando.
    running: bool,
    /// Contador de frames.
    frame_count: u64,
    key_events: u64,
    mouse_events: u64,
    /// Portas de clientes conectados.
    client_ports: Vec<ClientPort>,
    /// Janela com foco.
    focused_window: Option<u32>,
    /// Estado do mouse.
    mouse: MouseState,
    /// Estado de arraste.
    drag: DragState,
    /// Estado de click.
    click: ClickState,
    /// Porta da taskbar.
    taskbar_port: Option<Port>,
    panel: Option<u32>,
    panel_pressed: bool,
    alt: bool,
    super_down: bool,
    resizing: Option<Resize>,
    selection_start: Option<Point>,
    client_press: Option<u32>,
}

impl Server {
    /// Cria novo servidor.
    pub fn new() -> SysResult<Self> {
        // Use write_str direto para garantir que o log aparece (sem alocação)
        let _ = redpowder::console::write_str("[Firefly] Server::new() ENTRY\n");

        // 1. Criar porta IPC
        let _ = redpowder::console::write_str("[Firefly] Criando porta IPC...\n");
        let port = Port::create(COMPOSITOR_PORT, 128)?;
        let _ = redpowder::console::write_str("[Firefly] Porta IPC criada OK\n");

        // 2. Obter informações do display
        let _ = redpowder::console::write_str("[Firefly] Obtendo info display...\n");
        let fb_info = get_info()?;
        let _ = redpowder::console::write_str("[Firefly] Display info OK\n");
        redpowder::println!(
            "[Firefly] Display: {}x{} stride={}",
            fb_info.width,
            fb_info.height,
            fb_info.stride
        );

        // 3. Criar DisplayInfo para gfx_types
        let display_info = DisplayInfo {
            id: 0,
            width: fb_info.width,
            height: fb_info.height,
            refresh_rate_mhz: 60_000,
            format: gfx_types::color::PixelFormat::ARGB8888,
            stride: fb_info.stride * 4,
        };

        // 4. Criar motor de renderização
        let render_engine = RenderEngine::new(display_info);

        Ok(Self {
            port,
            render_engine,
            input: InputManager::new(),
            running: true,
            frame_count: 0,
            key_events: 0,
            mouse_events: 0,
            client_ports: Vec::new(),
            focused_window: None,
            mouse: MouseState::new(),
            drag: DragState::new(),
            click: ClickState::new(),
            taskbar_port: None,
            panel: None,
            panel_pressed: false,
            alt: false,
            super_down: false,
            resizing: None,
            selection_start: None,
            client_press: None,
        })
    }

    /// Executa o loop principal do compositor.
    pub fn run(&mut self) -> SysResult<()> {
        let mut msg_buf = [0u8; MAX_MSG_SIZE];
        let mut loop_count = 0u64;

        redpowder::println!("[Firefly] Entrando no loop principal");

        while self.running {
            loop_count += 1;

            // Log periódico
            if loop_count % 600 == 0 {
                let (_, win_count) = self.render_engine.stats();
                redpowder::println!(
                    "[Firefly] Loop {}, {} janelas, foco={:?}, teclas={}, mouse={}, pos=({},{})",
                    loop_count, win_count, self.focused_window,
                    self.key_events, self.mouse_events, self.mouse.x, self.mouse.y
                );
            }

            // 1. Processar mensagens IPC
            self.process_messages(&mut msg_buf)?;

            // 2. Renderizar frame
            self.render_engine.render(self.mouse.x, self.mouse.y)?;
            self.frame_count += 1;

            // 3. Estabilizar framerate
            let _ = redpowder::time::sleep(FRAME_INTERVAL_MS);
        }

        Ok(())
    }

    // =========================================================================
    // PROCESSAMENTO DE MENSAGENS
    // =========================================================================

    fn process_messages(&mut self, buf: &mut [u8; MAX_MSG_SIZE]) -> SysResult<()> {
        while let Ok(size) = self.port.recv(buf, 0) {
            if size > 0 {
                self.handle_message(&buf[..size])?;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn handle_message(&mut self, data: &[u8]) -> SysResult<()> {
        if data.len() < 4 {
            return Ok(());
        }

        let opcode = unsafe { *(data.as_ptr() as *const u32) };

        match opcode {
            opcodes::CREATE_WINDOW => {
                let (window_id, layer) = handlers::handle_create_window(
                    &mut self.render_engine,
                    &mut self.client_ports,
                    self.taskbar_port.as_ref(),
                    data,
                )?;

                if layer == LayerType::Panel && self.panel.is_none() {
                    self.panel = Some(window_id);
                } else if layer == LayerType::Normal {
                    self.focus(Some(window_id));
                }
            }
            opcodes::COMMIT_RESIZE if data.len() == core::mem::size_of::<redpowder::window::protocol::ResizeWindowRequest>() => {
                let req = unsafe { data.as_ptr().cast::<redpowder::window::protocol::ResizeWindowRequest>().read_unaligned() };
                if let Some(w) = self.render_engine.get_window_mut(req.window_id) {
                    let n = req.width as u64 * req.height as u64;
                    if w.layer == LayerType::Normal && n > 0 && n <= (w.shm.size() / 4) as u64 {
                        w.buffer_size = Size::new(req.width, req.height);
                        w.set_has_content();
                    }
                }
            }
            opcodes::COMMIT_BUFFER => {
                handlers::handle_commit_buffer(&mut self.render_engine, data);
            }
            opcodes::DESTROY_WINDOW => {
                let req = unsafe { &*(data.as_ptr() as *const DestroyWindowRequest) };
                if self.focused_window == Some(req.window_id) {
                    self.focus(None);
                }
                if self.panel == Some(req.window_id) {
                    self.panel = None;
                    self.render_engine.popup_open = false;
                    self.panel_pressed = false;
                }
                handlers::handle_destroy_window(
                    &mut self.render_engine,
                    &mut self.client_ports,
                    self.taskbar_port.as_ref(),
                    req.window_id,
                );
            }
            opcodes::INPUT_UPDATE => {
                self.handle_input_update(data)?;
            }
            opcodes::MINIMIZE_WINDOW => {
                let req = unsafe { &*(data.as_ptr() as *const WindowOpRequest) };
                if self.focused_window == Some(req.window_id) {
                    self.focus(None);
                }
                handlers::handle_minimize_window(
                    &mut self.render_engine,
                    self.taskbar_port.as_ref(),
                    req.window_id,
                );
            }
            opcodes::RESTORE_WINDOW => {
                let req = unsafe { &*(data.as_ptr() as *const WindowOpRequest) };
                if let Some(window_id) = handlers::handle_restore_window(
                    &mut self.render_engine,
                    self.taskbar_port.as_ref(),
                    req.window_id,
                ) {
                    self.focus(Some(window_id));
                }
            }
            opcodes::SET_PANEL_POPUP if data.len() == core::mem::size_of::<WindowOpRequest>() => {
                let req = unsafe { data.as_ptr().cast::<WindowOpRequest>().read_unaligned() };
                if Some(req.window_id) == self.panel || req.window_id == 0 {
                    self.render_engine.popup_open = req.window_id != 0;
                }
            }
            opcodes::REGISTER_TASKBAR => {
                let req = unsafe { &*(data.as_ptr() as *const RegisterTaskbarRequest) };
                if let Some(port) = handlers::handle_register_taskbar(req) {
                    self.taskbar_port = Some(port);
                }
            }
            _ => {
                redpowder::println!("[Firefly] Opcode desconhecido: {:#x}", opcode);
            }
        }

        Ok(())
    }

    // =========================================================================
    // INPUT
    // =========================================================================

    fn handle_input_update(&mut self, data: &[u8]) -> SysResult<()> {
        if data.len() < core::mem::size_of::<InputUpdateRequest>() {
            return Ok(());
        }

        let req = unsafe { &*(data.as_ptr() as *const InputUpdateRequest) };

        // Atualizar estado interno
        self.input.update_from_service(
            req.event_type,
            req.key_code,
            req.key_pressed,
            req.mouse_x,
            req.mouse_y,
            req.mouse_buttons,
        );

        // Processar teclado
        if req.event_type == 1 {
            self.key_events += 1;
            let down = req.key_pressed == 1;
            let code = req.key_code;
            if code == KeyCode::Alt as u32 {
                self.alt = down;
            }
            if code == KeyCode::SuperLeft as u32 || code == KeyCode::SuperRight as u32 {
                if down && !self.super_down {
                    if let Some(id) = self.panel {
                        dispatch_key_event(&self.client_ports, id, code, true);
                    }
                }
                self.super_down = down;
                return Ok(());
            }
            if self.alt && code == KeyCode::F4 as u32 {
                if down && !self.render_engine.popup_open {
                    if let Some(id) = self.focused_window {
                        self.close(id);
                    }
                }
                return Ok(());
            }
            let target = if self.render_engine.popup_open { self.panel } else { self.focused_window };
            if let Some(id) = target {
                dispatch_key_event(&self.client_ports, id, code, down);
            }
        }

        // Processar mouse
        if req.event_type == 2 {
            self.mouse_events += 1;
            let top = redpowder::window::protocol::TOP_BAR_HEIGHT as i32;
            if let Some(id) = self.panel {
                if self.render_engine.popup_open || self.mouse.y < top || req.mouse_y < top {
                    super::dispatch::dispatch_motion(&self.client_ports, id, req.mouse_x, req.mouse_y);
                }
            }
            self.mouse.update(req.mouse_x, req.mouse_y);
            self.process_mouse_input(req.mouse_buttons)?;
        }

        Ok(())
    }

    fn process_mouse_input(&mut self, buttons: u32) -> SysResult<()> {
        let x = self.mouse.x;
        let y = self.mouse.y;

        // Capturar também a soltura do clique que fechou o menu, preservando
        // o foco e o arraste do aplicativo por baixo da área transparente.
        if let Some(id) = self.panel {
            let over_bar = y < redpowder::window::protocol::TOP_BAR_HEIGHT as i32;
            if self.mouse.left_just_pressed(buttons) && (over_bar || self.render_engine.popup_open) {
                self.panel_pressed = true;
                dispatch_mouse_event(&self.client_ports, id, x, y, buttons, true);
            }
            if self.panel_pressed {
                self.panel_pressed = self.mouse.left_pressed(buttons);
                self.mouse.save_buttons(buttons);
                return Ok(());
            }
        }

        if self.selection_start.is_some() {
            self.render_engine.selection = if self.mouse.left_pressed(buttons) {
                self.selection_start.map(|p| Rect::from_points(p, Point::new(x, y)))
            } else {
                self.selection_start = None;
                None
            };
            self.mouse.save_buttons(buttons);
            return Ok(());
        }

        if let Some(resize) = self.resizing {
            let rect = resize.bounds(x, y, self.render_engine.size());
            if let Some(w) = self.render_engine.get_window_mut(resize.id) {
                w.move_to(rect.x, rect.y);
                w.resize(rect.width, rect.height);
                // Um único evento no fim do gesto evita encher a fila IPC.
                if self.mouse.left_just_released(buttons) {
                    let content = w.content();
                    super::dispatch::resize(&self.client_ports, resize.id, content.width, content.height);
                }
            }
            if !self.mouse.left_pressed(buttons) {
                self.resizing = None;
            }
            self.mouse.save_buttons(buttons);
            return Ok(());
        }

        self.render_engine.resize_cursor = self.edges(x, y);
        // Click (press)
        if self.mouse.left_just_pressed(buttons) {
            self.handle_mouse_click(x, y, buttons)?;
        }

        // Drag
        if let Some(win_id) = self.drag.window_id {
            if self.mouse.left_pressed(buttons) {
                let new_x = x - self.drag.offset_x;
                let new_y = y - self.drag.offset_y;
                if (x - self.click.point.0).abs() <= 4 && (y - self.click.point.1).abs() <= 4 {
                    self.mouse.save_buttons(buttons);
                    return Ok(());
                }
                if self.click.last_window.is_some() {
                    self.click.clear();
                }
                let screen = self.render_engine.size();
                let width = self.render_engine.get_window(win_id).map_or(0, |w| w.size.width);
                let right = screen.width.saturating_sub(width) as i32;
                let height = self.render_engine.get_window(win_id).map_or(0, |w| w.size.height);
                let bottom = screen.height.saturating_sub(height) as i32;
                self.render_engine.move_window(win_id, new_x.clamp(0, right), new_y.min(bottom));
                self.render_engine.full_screen_damage();
            } else {
                self.drag.stop();
            }
        }

        // Release
        if self.mouse.left_just_released(buttons) {
            if let Some(focused) = self.client_press.take() {
                let (rel_x, rel_y) = self.get_relative_coords(focused, x, y);
                dispatch_mouse_event(&self.client_ports, focused, rel_x, rel_y, buttons, false);
            }
            self.drag.stop();
        }

        self.mouse.save_buttons(buttons);
        Ok(())
    }

    fn focus(&mut self, target: Option<u32>) {
        if self.focused_window == target {
            return;
        }
        for (id, event) in [(self.focused_window, lifecycle_events::UNFOCUSED),
                            (target, lifecycle_events::FOCUSED)] {
            if let Some(win) = id.and_then(|id| self.render_engine.get_window(id)) {
                send_lifecycle_event(self.taskbar_port.as_ref(), event, win.id.0, &win.title);
            }
        }
        self.focused_window = target;
        self.render_engine.set_focus(target);
        if let Some(id) = target {
            self.render_engine.bring_to_front(id);
        }
    }

    fn close(&mut self, id: u32) {
        if self.focused_window == Some(id) {
            self.focus(None);
        }
        super::dispatch::close(&self.client_ports, id);
        handlers::handle_destroy_window(
            &mut self.render_engine, &mut self.client_ports, self.taskbar_port.as_ref(), id,
        );
    }

    fn edges(&self, x: i32, y: i32) -> (i32, i32) {
        let Some(w) = self.render_engine.window_at_point(x, y)
            .and_then(|id| self.render_engine.get_window(id)) else { return (0, 0) };
        if !w.has_decorations() || w.state != WindowState::Normal {
            return (0, 0);
        }
        let r = w.rect();
        let edge = |v, start, end| if v < start + 4 { -1 } else if v >= end - 4 { 1 } else { 0 };
        (edge(x, r.x, r.right()), edge(y, r.y, r.bottom()))
    }

    fn handle_mouse_click(&mut self, x: i32, y: i32, buttons: u32) -> SysResult<()> {
        let target = self.render_engine.window_at_point(x, y);
        let Some(win) = target.and_then(|id| self.render_engine.get_window(id)) else {
            self.focus(None);
            return Ok(());
        };
        if win.layer != LayerType::Normal {
            let layer = win.layer;
            self.focus(None);
            self.click.clear();
            if layer == LayerType::Background {
                self.selection_start = Some(Point::new(x, y));
            }
            return Ok(());
        }
        let window_id = win.id.0;
        let rect = win.rect();
        let title = win.title_height() as i32;
        self.focus(Some(window_id));
        let edges = self.edges(x, y);
        if edges != (0,0) {
            self.click.clear();
            self.resizing = Some(Resize { id: window_id, initial: rect, edges, origin: (x, y) });
            return Ok(());
        }
        if y < rect.y + title {
            let distance = rect.right() - x;
            if distance <= BUTTON {
                self.close(window_id);
            } else if distance <= 2 * BUTTON {
                self.focus(None);
                handlers::handle_minimize_window(&mut self.render_engine, self.taskbar_port.as_ref(), window_id);
            } else {
                let now = redpowder::time::clock().ok().filter(|&t| t > 0)
                    .unwrap_or(self.frame_count * FRAME_INTERVAL_MS);
                let (px, py) = self.click.point;
                if self.click.is_double_click(window_id, now) && (x-px).abs() <= 5 && (y-py).abs() <= 5 {
                    let screen_size = self.render_engine.size();
                    if let Some(win) = self.render_engine.get_window_mut(window_id) {
                        if win.state == gfx_types::window::WindowState::Maximized {
                            win.restore();
                        } else {
                            win.maximize(screen_size);
                        }
                        let event = if win.state == gfx_types::window::WindowState::Maximized {
                            lifecycle_events::MAXIMIZED
                        } else {
                            lifecycle_events::UNMAXIMIZED
                        };
                        send_lifecycle_event(self.taskbar_port.as_ref(), event, window_id, &win.title);
                        let content = win.content();
                        super::dispatch::resize(&self.client_ports, window_id, content.width, content.height);
                        self.render_engine.full_screen_damage();
                    }
                    self.click.clear();
                } else {
                    self.click.register(window_id, now);
                    self.click.point = (x,y);
                    if self.render_engine.get_window(window_id).is_some_and(|w| w.state == WindowState::Normal) {
                        self.drag.start(window_id, x - rect.x, y - rect.y);
                    }
                }
            }
        } else {
            self.click.clear();
            self.client_press = Some(window_id);
            let (cx, cy) = self.get_relative_coords(window_id, x, y);
            dispatch_mouse_event(&self.client_ports, window_id, cx, cy, buttons, true);
        }
        Ok(())
    }

    fn get_relative_coords(&self, window_id: u32, x: i32, y: i32) -> (i32, i32) {
        if let Some(win) = self.render_engine.get_window(window_id) {
            let local = win.to_local(x, y);
            (local.x, local.y)
        } else {
            (x, y)
        }
    }
}
