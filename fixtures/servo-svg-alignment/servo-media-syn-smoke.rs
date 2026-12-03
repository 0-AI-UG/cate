mod audio_node {
    pub struct ChannelInfo(pub usize);

    pub trait AudioNodeCommon {
        fn channel_info(&self) -> &ChannelInfo;
        fn channel_info_mut(&mut self) -> &mut ChannelInfo;
    }
}

#[derive(servo_media_derive::AudioNodeCommon)]
struct Node {
    channel_info: audio_node::ChannelInfo,
}

#[test]
fn audio_node_derivation_reads_and_updates_the_same_channels() {
    use audio_node::AudioNodeCommon;

    let mut node = Node {
        channel_info: audio_node::ChannelInfo(2),
    };
    assert_eq!(node.channel_info().0, 2);
    node.channel_info_mut().0 = 6;
    assert_eq!(node.channel_info().0, 6);
    assert_eq!(node.channel_info.0, 6);
}
