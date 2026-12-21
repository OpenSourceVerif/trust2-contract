const path = require('path');

module.exports = (_env, argv) => {
  const isProduction = argv.mode === 'production';
  return {
    entry: './src/main.tsx',
    module: {
      rules: [
        {
          test: /\.tsx?$/,
          use: 'ts-loader',
          exclude: /node_modules/,
        },
        {
          test: /\.css$/i,
          use: ['style-loader', 'css-loader'],
        },
      ],
    },
    resolve: {
      extensions: ['.tsx', '.ts', '.js'],
    },
    output: {
      filename: 'bundle.js',
      path: path.resolve(__dirname, 'dist'),
      clean: true,
    },
    optimization: {
      minimize: isProduction,
    },
    devtool: isProduction ? false : 'eval-source-map',
  };
};
