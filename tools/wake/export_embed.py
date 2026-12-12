"""Export the embedding network alone (76 log-mel frames -> 96-d) and the mel constants.
Source: androiddrew/google-speech-embedding-pytorch @ ad7a3dd9 (Apache-2.0 conversion of Google's speech_embedding/1)."""
import sys, numpy as np, torch
from naptrap.google import GoogleSpeechEmbedding
src, out = sys.argv[1], sys.argv[2]
g = GoogleSpeechEmbedding.from_pretrained(src)
class Net(torch.nn.Module):
    def __init__(s): super().__init__(); s.g = g
    def forward(s, mel):  # [76, 32] -> [1, 96]
        return s.g.encode_log_mel(mel)
torch.onnx.export(Net().eval(), (torch.zeros(76, 32),), out + "/embed.onnx", input_names=["mel"], output_names=["emb"],
                  opset_version=17, dynamo=False, do_constant_folding=True)
# window (400) and mel matrix (257x32) as raw little-endian f32, for the Rust front end
np.concatenate([g.window.numpy().ravel(), g.mel_matrix.numpy().ravel()]).astype("<f4").tofile(out + "/mel.f32")
