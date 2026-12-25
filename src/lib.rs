pub mod audio;
pub mod backend;
pub mod cleanup;
pub mod config;
pub mod controller;
pub mod feedback;
mod grammar;
pub mod hook;
mod itn;
pub mod learned;
pub mod output;
pub mod process;
mod rebuild;
pub mod recovery;
mod restarts;
pub mod segments;
#[cfg(feature = "desktop")]
pub mod service;
pub mod setup;
pub mod shortcuts;
pub mod text_processing;
pub mod vocabulary;

#[cfg(feature = "desktop")]
pub mod app;
#[cfg(feature = "desktop")]
pub mod ui;
