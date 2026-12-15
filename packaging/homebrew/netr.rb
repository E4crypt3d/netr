cask "netr" do
  version "0.3.2"
  sha256 "REPLACE_WITH_SHA256_OF_netr-macos-universal"

  url "https://github.com/E4crypt3d/netr/releases/download/v#{version}/netr-macos-universal",
      verified: "github.com/E4crypt3d/netr/"
  name "Netr"
  desc "Native menu bar network speed monitor"
  homepage "https://github.com/E4crypt3d/netr"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :ventura"

  binary "netr-macos-universal", target: "netr"
end
